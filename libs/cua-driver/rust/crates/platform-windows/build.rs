// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Refuses the test-only `recordable-marks` feature in a release-profile build.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_RECORDABLE_MARKS").is_some()
        && std::env::var("PROFILE").as_deref() == Ok("release")
    {
        panic!("recordable-marks is test-only and cannot be enabled in release artifacts");
    }
}
