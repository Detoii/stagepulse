//! Embeds `packaging/stagepulse.ico` into the Windows `stagepulse.exe` binary as a standard
//! Win32 `RT_GROUP_ICON` / `RT_ICON` resource so Explorer, Taskbar, Desktop, and Start Menu
//! shortcuts automatically display the StagePulse logo without external dependencies.

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir
        .join("..")
        .join("..")
        .join("packaging")
        .join("stagepulse.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let ico = fs::read(&ico_path).expect("failed to read packaging/stagepulse.ico");
    let res = build_win32_icon_res(&ico).expect("invalid stagepulse.ico");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_path = out_dir.join("stagepulse_icon.res");
    fs::write(&res_path, res).expect("failed to write stagepulse_icon.res");

    println!("cargo:rustc-link-arg-bin=stagepulse={}", res_path.display());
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
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn build_win32_icon_res(ico: &[u8]) -> Result<Vec<u8>, &'static str> {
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

    let mut res = Vec::with_capacity(ico.len() + 512);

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
        let image_end = image_offset.checked_add(bytes_in_res).ok_or("ico overflow")?;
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
    Ok(res)
}
