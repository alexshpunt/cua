// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Versioned, memory-only samples, requested by the elected renderer. Neither
//! network clients nor another desktop session can open a sample. The renderer
//! never waits for a publisher or parses a sensitive payload on the window thread.

use super::{Agent, PrivateDetails, EXPIRE_MS};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc;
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

const MAX_FRAME: usize = 2_048;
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
    fn current(row: &Agent, now: u64) -> Option<Self> {
        let cursor = row.cursor.as_ref()?;
        if !row.active
            || !(row.point || row.panel)
            || now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS
        {
            return None;
        }
        Some(Self {
            row: row.id.clone(),
            generation: cursor.generation,
            revision: cursor.private_revision?,
        })
    }
}

pub(super) fn current(row: &Agent, now: u64, expected: &Reference) -> bool {
    Reference::current(row, now).as_ref() == Some(expected)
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

fn pipe_name(session: u32, publisher: &str) -> String {
    format!(r"\\.\pipe\Cua.DesktopActivity.Private.v2.{session}.{publisher}")
}

/// The exact token user can connect; a Windows session match is checked on
/// each connection. No default DACL, inherited HANDLE or remote clients.
fn server(name: &str) -> Option<NamedPipeServer> {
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
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .in_buffer_size(MAX_FRAME as u32 + 2)
            .out_buffer_size(MAX_FRAME as u32 + 2)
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

async fn read_frame<T: DeserializeOwned>(pipe: &mut (impl AsyncRead + Unpin)) -> io::Result<T> {
    let len = usize::from(pipe.read_u16_le().await?);
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(malformed());
    }
    let mut data = vec![0; len];
    pipe.read_exact(&mut data).await?;
    serde_json::from_slice(&data).map_err(|_| malformed())
}

async fn write_frame<T: Serialize>(
    pipe: &mut (impl AsyncWrite + Unpin),
    message: &T,
) -> io::Result<()> {
    let data = serde_json::to_vec(message).map_err(|_| malformed())?;
    if data.len() > MAX_FRAME {
        return Err(malformed());
    }
    let mut frame = Vec::with_capacity(data.len() + 2);
    frame.extend_from_slice(&(data.len() as u16).to_le_bytes());
    frame.extend_from_slice(&data);
    pipe.write_all(&frame).await
}

async fn serve(
    mut pipe: NamedPipeServer,
    session: u32,
    lookup: impl Fn(&Reference) -> Option<PrivateDetails>,
) {
    loop {
        if pipe.connect().await.is_err() {
            break;
        }
        let mut peer = 0;
        if unsafe { GetNamedPipeClientSessionId(HANDLE(pipe.as_raw_handle()), &mut peer) }.is_ok()
            && peer == session
        {
            // Wait for the client to read/close before disconnect discards unread bytes.
            let _ = tokio::time::timeout(TIMEOUT, async {
                let requested: Reference = read_frame(&mut pipe).await?;
                let sample = lookup(&requested);
                write_frame(&mut pipe, &sample).await?;
                let _ = pipe.read_u8().await;
                Ok::<_, io::Error>(())
            })
            .await;
        }
        let _ = pipe.disconnect();
    }
}

async fn query(session: u32, reference: &Reference) -> Option<PrivateDetails> {
    let (publisher, expected_pid) = owner(&reference.row)?;
    let mut pipe = ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(pipe_name(session, publisher))
        .ok()?;
    let mut pid = 0;
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    if pid != expected_pid {
        return None;
    }
    write_frame(&mut pipe, reference).await.ok()?;
    let sample: Option<PrivateDetails> = read_frame(&mut pipe).await.ok()?;
    let sample = sample?;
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
    Some(sample)
}

struct Entry {
    expected: Reference,
    attempted: Option<u64>,
    sample: Option<PrivateDetails>,
}

pub(super) struct Cache {
    request: async_mpsc::Sender<Reference>,
    result: mpsc::Receiver<(Reference, PrivateDetails)>,
    entries: HashMap<String, Entry>,
}

impl Cache {
    pub(super) fn start(
        session: u32,
        publisher: &str,
        lookup: impl Fn(&Reference) -> Option<PrivateDetails> + Send + 'static,
    ) -> Option<Self> {
        let (request, mut requests) = async_mpsc::channel::<Reference>(BUDGET);
        let (results, result) = mpsc::sync_channel(BUDGET);
        let name = pipe_name(session, publisher);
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
                    let Some(pipe) = server(&name) else {
                        return;
                    };
                    let querying = async {
                        while let Some(reference) = requests.recv().await {
                            if let Ok(Some(sample)) =
                                tokio::time::timeout(TIMEOUT, query(session, &reference)).await
                            {
                                let _ = results.try_send((reference, sample));
                            }
                        }
                    };
                    tokio::select! { _ = serve(pipe, session, lookup) => {}, _ = querying => {} }
                });
            })
            .ok()?;
        Some(Self {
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
            .filter_map(|row| Reference::current(row, now))
            .collect::<Vec<_>>();
        self.entries
            .retain(|_, entry| desired.contains(&entry.expected));
        while let Ok((expected, sample)) = self.result.try_recv() {
            if let Some(entry) = self
                .entries
                .get_mut(&expected.row)
                .filter(|entry| entry.expected == expected)
            {
                entry.sample = Some(sample);
            }
        }
        for expected in desired {
            let entry = self.entries.entry(expected.row.clone()).or_insert(Entry {
                expected,
                attempted: None,
                sample: None,
            });
            if entry.sample.is_none()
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

    pub(super) fn sample(&self, row: &Agent) -> Option<&PrivateDetails> {
        self.entries.get(&row.id)?.sample.as_ref()
    }
}
