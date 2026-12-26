// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Versioned, memory-only samples, requested by the elected renderer. Neither
//! network clients nor another desktop session can open a sample. The renderer
//! never waits for a publisher or parses a sensitive payload on the window thread.

use super::{exact_window, Agent, DesktopActivityPreview, PrivateDetails};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::{mpsc, Arc};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::mpsc as async_mpsc;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows::Win32::System::Pipes::{GetNamedPipeClientSessionId, GetNamedPipeServerProcessId};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

// A full set of marks with 200-character labels stays well under this.
const METADATA_FRAME: usize = 16_384;
const PREVIEW_FRAME: usize = cua_driver_contract::MAX_ACTIVITY_PREVIEW_DATA + METADATA_FRAME;

#[derive(Clone, Copy)]
pub(super) enum Lane {
    Metadata,
    Preview,
}

impl Lane {
    fn max_frame(self) -> usize {
        match self {
            Self::Metadata => METADATA_FRAME,
            Self::Preview => PREVIEW_FRAME,
        }
    }
}
const BUDGET: usize = 16;
const RETRY_MS: u64 = 280;
const TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reference {
    pub(super) row: String,
    pub(super) generation: u64,
    pub(super) revision: u64,
}

impl Reference {
    fn current(row: &Agent, now: u64, lane: Lane) -> Option<Self> {
        let cursor = row.cursor.as_ref()?;
        if !row.active || !(row.point || row.panel || row.outline) || cursor.expired(now) {
            return None;
        }
        Some(Self {
            row: row.id.clone(),
            generation: cursor.generation,
            revision: match lane {
                Lane::Metadata => cursor.private_revision?,
                Lane::Preview if row.point => cursor.preview_revision?,
                Lane::Preview => return None,
            },
        })
    }
}

pub(super) fn current(row: &Agent, now: u64, expected: &Reference, lane: Lane) -> bool {
    Reference::current(row, now, lane).as_ref() == Some(expected)
}

fn owner(row: &str) -> Option<(&str, u32)> {
    let (publisher, slot) = row.split_once('/')?;
    if slot.len() > 20 || slot.is_empty() || !slot.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (pid, nonce) = publisher.split_once('-')?;
    if pid.len() > 10 || nonce.len() != 32 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((publisher, pid.parse::<u32>().ok().filter(|pid| *pid != 0)?))
}

fn pipe_name(session: u32, publisher: &str, lane: Lane) -> String {
    // Older drivers can still publish and render metadata under the same lease.
    let protocol = match lane {
        Lane::Metadata => "Private.v2",
        Lane::Preview => "Preview.v1",
    };
    format!(r"\\.\pipe\Cua.DesktopActivity.{protocol}.{session}.{publisher}")
}

/// The exact token user can connect; a Windows session match is checked on
/// each connection. No default DACL, inherited HANDLE or remote clients.
fn server(name: &str, lane: Lane, first: bool) -> Option<NamedPipeServer> {
    let mut token = HANDLE::default();
    let mut buffer = [0usize; 32];
    let mut size = 0;
    let mut sid = PWSTR::null();
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let query = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            std::mem::size_of_val(&buffer) as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        query.ok()?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        ConvertSidToStringSidW(user.User.Sid, &mut sid).ok()?;
        let user = sid.to_string();
        let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
        let user = user.ok()?;
        let sddl: Vec<u16> = format!("D:P(A;;GRGW;;;{user})")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .ok()?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: windows::core::BOOL(0),
        };
        let result = ServerOptions::new()
            .first_pipe_instance(first)
            .max_instances(2)
            .reject_remote_clients(true)
            .in_buffer_size(METADATA_FRAME as u32 + 2)
            .out_buffer_size(lane.max_frame() as u32 + 2)
            .create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        result.ok()
    }
}

fn malformed() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

async fn read_frame<T: DeserializeOwned>(
    pipe: &mut (impl AsyncRead + Unpin),
    max: usize,
) -> io::Result<T> {
    let len = usize::from(pipe.read_u16_le().await?);
    if !(1..=max).contains(&len) {
        return Err(malformed());
    }
    let mut data = vec![0; len];
    pipe.read_exact(&mut data).await?;
    serde_json::from_slice(&data).map_err(|_| malformed())
}

async fn write_frame<T: Serialize>(
    pipe: &mut (impl AsyncWrite + Unpin),
    message: &T,
    max: usize,
) -> io::Result<()> {
    let data = serde_json::to_vec(message).map_err(|_| malformed())?;
    if data.len() > max {
        return Err(malformed());
    }
    let mut frame = Vec::with_capacity(data.len() + 2);
    frame.extend_from_slice(&(data.len() as u16).to_le_bytes());
    frame.extend_from_slice(&data);
    pipe.write_all(&frame).await
}

async fn serve<W: Serialize>(
    name: &str,
    session: u32,
    lane: Lane,
    lookup: impl Fn(&Reference) -> Option<W>,
) {
    let Some(mut listener) = server(name, lane, true) else {
        return;
    };
    loop {
        if listener.connect().await.is_err() {
            break;
        }
        // A disconnected pipe retains completed overlapped reads in Mio. A
        // new handle prevents the previous client's EOF from ending this reply.
        // Keep one listener open so the name and ACL stay owned between clients.
        let Some(next) = server(name, lane, false) else {
            break;
        };
        let mut pipe = std::mem::replace(&mut listener, next);
        let mut peer = 0;
        if unsafe { GetNamedPipeClientSessionId(HANDLE(pipe.as_raw_handle()), &mut peer) }.is_ok()
            && peer == session
        {
            // Closing the handle can discard buffered bytes. Wait for the client to finish.
            let _ = tokio::time::timeout(TIMEOUT, async {
                let requested: Reference = read_frame(&mut pipe, METADATA_FRAME).await?;
                let sample = lookup(&requested);
                write_frame(&mut pipe, &sample, lane.max_frame()).await?;
                let _ = pipe.read_u8().await;
                Ok::<_, io::Error>(())
            })
            .await;
        }
    }
}

async fn query<W: DeserializeOwned>(session: u32, reference: &Reference, lane: Lane) -> Option<W> {
    let (publisher, expected_pid) = owner(&reference.row)?;
    let mut pipe = ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(pipe_name(session, publisher, lane))
        .ok()?;
    let mut pid = 0;
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    if pid != expected_pid {
        return None;
    }
    write_frame(&mut pipe, reference, METADATA_FRAME)
        .await
        .ok()?;
    let sample: Option<W> = read_frame(&mut pipe, lane.max_frame()).await.ok()?;
    sample
}

pub(super) fn checked_details(sample: PrivateDetails) -> Option<PrivateDetails> {
    if let Some(caption) = &sample.caption {
        caption.validate().ok()?;
    }
    if sample
        .typed
        .as_ref()
        .is_some_and(|typed| !cua_driver_contract::activity_label_is_valid(&typed.text, 200))
    {
        return None;
    }
    if sample.marks.len() > super::marks::KEEP
        || sample.marks.iter().any(|entry| {
            entry.mark.validate().is_err()
                || entry.final_label.as_deref().is_some_and(|label| {
                    !cua_driver_contract::activity_label_is_valid(
                        label,
                        cua_driver_contract::MAX_ACTIVITY_MARK_LABEL,
                    )
                })
        })
    {
        return None;
    }
    Some(sample)
}

pub(super) struct RenderPreview {
    pub(super) target: super::Window,
    pub(super) pixmap: Arc<tiny_skia::Pixmap>,
}

pub(super) fn decode_thumbnail(preview: DesktopActivityPreview) -> Option<RenderPreview> {
    preview.validate().ok()?;
    if !exact_window(&preview.target) {
        return None;
    }
    let pixmap = cursor_overlay::activity::decode_thumbnail(preview.data)?;
    Some(RenderPreview {
        target: preview.target,
        pixmap: Arc::new(pixmap),
    })
}

struct Entry<S> {
    expected: Reference,
    attempted: Option<u64>,
    sample: Option<S>,
    stale: bool,
}

pub(super) struct Cache<S> {
    lane: Lane,
    request: async_mpsc::Sender<Reference>,
    result: mpsc::Receiver<(Reference, S)>,
    entries: HashMap<String, Entry<S>>,
}

impl<S: Send + 'static> Cache<S> {
    pub(super) fn start<W: Serialize + DeserializeOwned + 'static>(
        session: u32,
        publisher: &str,
        lane: Lane,
        lookup: impl Fn(&Reference) -> Option<W> + Send + 'static,
        render_sample: impl Fn(W) -> Option<S> + Send + 'static,
    ) -> Option<Self> {
        let (request, mut requests) = async_mpsc::channel::<Reference>(BUDGET);
        let (results, result) = mpsc::sync_channel(BUDGET);
        let name = pipe_name(session, publisher, lane);
        std::thread::Builder::new()
            .name("cua-activity-private".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async {
                    let querying = async {
                        while let Some(reference) = requests.recv().await {
                            if let Ok(Some(sample)) =
                                tokio::time::timeout(TIMEOUT, query(session, &reference, lane)).await
                            {
                                if let Some(sample) = render_sample(sample) {
                                    let _ = results.try_send((reference, sample));
                                }
                            }
                        }
                    };
                    tokio::select! { _ = serve(&name, session, lane, lookup) => {}, _ = querying => {} }
                });
            })
            .ok()?;
        Some(Self {
            lane,
            request,
            result,
            entries: HashMap::new(),
        })
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        while self.result.try_recv().is_ok() {}
    }

    /// Invalidate by exact row ID, generation and revision before using an old reply.
    pub(super) fn refresh(&mut self, now: u64, rows: &[Agent]) {
        let desired = rows
            .iter()
            .filter_map(|row| Reference::current(row, now, self.lane))
            .collect::<Vec<_>>();
        // A newer revision of the same lifecycle keeps the last details until they
        // arrive, so marks do not blink on every step. A withdrawn revision drops them.
        let keep = matches!(self.lane, Lane::Metadata);
        self.entries.retain(|row, entry| {
            desired.iter().any(|reference| {
                reference.row == *row
                    && reference.generation == entry.expected.generation
                    && (keep || reference.revision == entry.expected.revision)
            })
        });
        while let Ok((expected, sample)) = self.result.try_recv() {
            if let Some(entry) = self
                .entries
                .get_mut(&expected.row)
                .filter(|entry| entry.expected == expected)
            {
                entry.sample = Some(sample);
                entry.stale = false;
            }
        }
        for expected in desired {
            let entry = self.entries.entry(expected.row.clone()).or_insert(Entry {
                expected: expected.clone(),
                attempted: None,
                sample: None,
                stale: false,
            });
            if entry.expected != expected {
                entry.expected = expected;
                entry.attempted = None;
                entry.stale = true;
            }
            if (entry.sample.is_none() || entry.stale)
                && entry
                    .attempted
                    .is_none_or(|last| now.saturating_sub(last) >= RETRY_MS)
            {
                if self.request.try_send(entry.expected.clone()).is_err() {
                    break;
                }
                entry.attempted = Some(now);
            }
        }
    }

    pub(super) fn sample(&self, row: &Agent) -> Option<&S> {
        self.entries.get(&row.id)?.sample.as_ref()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;

    #[tokio::test]
    async fn private_pipes_deliver_full_replies_to_successive_clients() {
        let pid = std::process::id();
        let mut session = 0;
        unsafe { ProcessIdToSessionId(pid, &mut session) }.unwrap();
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let publisher = format!("{pid}-{:032x}", u128::from_ne_bytes(nonce));

        for (lane, size) in [(Lane::Metadata, 128), (Lane::Preview, 14_400)] {
            let name = pipe_name(session, &publisher, lane);
            let lookup = |reference: &Reference| {
                Some(format!("{}:{}", reference.revision, "x".repeat(size)))
            };
            let verify = async {
                for revision in 1..=4 {
                    let request = Reference {
                        row: format!("{publisher}/00"),
                        generation: 1,
                        revision,
                    };
                    let answer: Option<String> = tokio::time::timeout(
                        Duration::from_secs(2),
                        query(session, &request, lane),
                    )
                    .await
                    .expect("client did not complete its local exchange");
                    let expected_prefix = format!("{revision}:");
                    assert!(
                        answer.is_some_and(|body| body.len() == size + expected_prefix.len()
                            && body.starts_with(&expected_prefix)),
                        "reply {revision} on the {size}-byte lane was missing, stale or short"
                    );
                    // Let the server observe the previous client closing before the next open.
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            };
            tokio::select! {
                biased;
                _ = serve(&name, session, lane, lookup) => panic!("pipe listener stopped"),
                _ = verify => {}
            }
        }
    }
}
