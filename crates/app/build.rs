//! Embeds `packaging/stagepulse.ico` (`RT_GROUP_ICON` / `RT_ICON`) and `VS_VERSIONINFO`
//! (`RT_VERSION`) into the Windows `stagepulse.exe` binary as standard Win32 resources so
//! Explorer, Taskbar, Desktop, and Start Menu shortcuts display the StagePulse logo and
//! product metadata without external build-time dependencies.

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir
        .join("..")
        .join("..")
        .join("packaging")
        .join("stagepulse.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let ico = fs::read(&ico_path).expect("failed to read packaging/stagepulse.ico");
    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let res = build_win32_res(&ico, &pkg_version).expect("failed to build Win32 resources");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_path = out_dir.join("stagepulse.res");
    fs::write(&res_path, res).expect("failed to write stagepulse.res");

    println!("cargo:rustc-link-arg-bin=stagepulse={}", res_path.display());
}

fn align4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn push_utf16_nul(out: &mut Vec<u8>, s: &str) {
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
}

fn push_res_record(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    const HEADER_SIZE: u32 = 32;
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&HEADER_SIZE.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MOVEABLE | PURE | DISCARDABLE
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // en-US
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    align4(out);
}

fn build_win32_res(ico: &[u8], version: &str) -> Result<Vec<u8>, &'static str> {
    if ico.len() < 6 {
        return Err("ico header truncated");
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 {
        return Err("invalid ico signature");
    }
    let dir_end = 6 + count * 16;
    if ico.len() < dir_end {
        return Err("ico directory truncated");
    }

    let mut res = Vec::with_capacity(ico.len() + 2048);

    // Mandatory 32-byte Win32 .res file header (empty null resource)
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&[0u8; 16]);

    let mut group_data = Vec::with_capacity(6 + count * 14);
    group_data.extend_from_slice(&ico[0..6]);

    for i in 0..count {
        let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
        let bytes_in_res = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let image_offset =
            u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let image_end = image_offset
            .checked_add(bytes_in_res)
            .ok_or("ico overflow")?;
        if image_end > ico.len() {
            return Err("ico image payload out of bounds");
        }

        let icon_id = (i + 1) as u16;
        push_res_record(&mut res, RT_ICON, icon_id, &ico[image_offset..image_end]);

        // GRPICONDIRENTRY: first 12 bytes of ICONDIRENTRY + 2-byte resource ID
        group_data.extend_from_slice(&entry[0..12]);
        group_data.extend_from_slice(&icon_id.to_le_bytes());
    }

    push_res_record(&mut res, RT_GROUP_ICON, 1, &group_data);

    let version_info = build_vs_version_info(version);
    push_res_record(&mut res, RT_VERSION, 1, &version_info);

    Ok(res)
}

fn parse_numeric_version(version: &str) -> (u16, u16, u16, u16) {
    let core = version.split('-').next().unwrap_or(version);
    let mut parts = core.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = parts.next().unwrap_or(0);
    (major, minor, patch, build)
}

fn build_version_string_entry(key: &str, value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let value_words = (value.encode_utf16().count() + 1) as u16;
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&value_words.to_le_bytes()); // wValueLength (in UTF-16 words)
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = text
    push_utf16_nul(&mut out, key);
    align4(&mut out);
    push_utf16_nul(&mut out, value);
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out
}

fn build_string_table(lang_codepage: &str, entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&0u16.to_le_bytes()); // wValueLength
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = text
    push_utf16_nul(&mut out, lang_codepage);
    for (idx, (k, v)) in entries.iter().enumerate() {
        align4(&mut out);
        out.extend_from_slice(&build_version_string_entry(k, v));
        if idx + 1 < entries.len() {
            align4(&mut out);
        }
    }
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out
}

fn build_string_file_info(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&0u16.to_le_bytes()); // wValueLength
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = text
    push_utf16_nul(&mut out, "StringFileInfo");
    align4(&mut out);
    out.extend_from_slice(&build_string_table("040904b0", entries));
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out
}

fn build_var_file_info() -> Vec<u8> {
    let mut var_entry = Vec::new();
    var_entry.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    var_entry.extend_from_slice(&4u16.to_le_bytes()); // wValueLength = 4 bytes
    var_entry.extend_from_slice(&0u16.to_le_bytes()); // wType = binary
    push_utf16_nul(&mut var_entry, "Translation");
    align4(&mut var_entry);
    var_entry.extend_from_slice(&0x0409u16.to_le_bytes()); // US English
    var_entry.extend_from_slice(&0x04B0u16.to_le_bytes()); // Unicode (UTF-16)
    let var_len = var_entry.len() as u16;
    var_entry[0..2].copy_from_slice(&var_len.to_le_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&0u16.to_le_bytes()); // wValueLength
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = text
    push_utf16_nul(&mut out, "VarFileInfo");
    align4(&mut out);
    out.extend_from_slice(&var_entry);
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out
}

fn build_vs_version_info(version: &str) -> Vec<u8> {
    let (major, minor, patch, build) = parse_numeric_version(version);
    let file_ver_ms = ((major as u32) << 16) | (minor as u32);
    let file_ver_ls = ((patch as u32) << 16) | (build as u32);
    let quad_version = format!("{major}.{minor}.{patch}.{build}");

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&52u16.to_le_bytes()); // wValueLength = sizeof(VS_FIXEDFILEINFO)
    out.extend_from_slice(&0u16.to_le_bytes()); // wType = binary
    push_utf16_nul(&mut out, "VS_VERSION_INFO");
    align4(&mut out);

    // VS_FIXEDFILEINFO (52 bytes)
    out.extend_from_slice(&0xFEEF_04BDu32.to_le_bytes()); // dwSignature
    out.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // dwStrucVersion
    out.extend_from_slice(&file_ver_ms.to_le_bytes()); // dwFileVersionMS
    out.extend_from_slice(&file_ver_ls.to_le_bytes()); // dwFileVersionLS
    out.extend_from_slice(&file_ver_ms.to_le_bytes()); // dwProductVersionMS
    out.extend_from_slice(&file_ver_ls.to_le_bytes()); // dwProductVersionLS
    out.extend_from_slice(&0x0000_003Fu32.to_le_bytes()); // dwFileFlagsMask
    out.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlags
    out.extend_from_slice(&0x0004_0004u32.to_le_bytes()); // dwFileOS = VOS_NT_WINDOWS32
    out.extend_from_slice(&0x0000_0001u32.to_le_bytes()); // dwFileType = VFT_APP
    out.extend_from_slice(&0u32.to_le_bytes()); // dwFileSubtype
    out.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateMS
    out.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateLS

    align4(&mut out);
    let entries = [
        ("CompanyName", "Detoi"),
        (
            "FileDescription",
            "StagePulse - DualSense Haptics, Adaptive Triggers & Telemetry HUD",
        ),
        ("FileVersion", quad_version.as_str()),
        ("InternalName", "stagepulse"),
        ("LegalCopyright", "Copyright (c) 2026 Detoi (BSD-3-Clause)"),
        ("OriginalFilename", "stagepulse.exe"),
        ("ProductName", "StagePulse"),
        ("ProductVersion", version),
    ];
    out.extend_from_slice(&build_string_file_info(&entries));

    align4(&mut out);
    out.extend_from_slice(&build_var_file_info());

    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out
}
