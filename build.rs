use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn write_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    // 32-byte Win32 RES header when both TYPE and NAME are numeric ordinals
    let data_size = data.len() as u32;
    let header_size: u32 = 32;
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags: MOVEABLE | PURE | DISCARDABLE
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId: en-US
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn build_icon_res(ico_path: &Path, res_path: &Path) {
    let ico = fs::read(ico_path).expect("assets/eniu.ico missing");
    assert!(ico.len() >= 6, "invalid ico header");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    assert!(count > 0 && ico.len() >= 6 + count * 16, "truncated ico directory");

    let mut res = Vec::new();
    // Standard 32-byte null RES marker at start of file
    write_res_entry(&mut res, 0, 0, &[]);

    // Build RT_GROUP_ICON payload (6-byte header + 14-byte GRPICONDIRENTRY per frame)
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(count as u16).to_le_bytes());

    for i in 0..count {
        let off = 6 + i * 16;
        let bytes_in_res = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]) as usize;
        let img_off = u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]]) as usize;
        let img = &ico[img_off..img_off + bytes_in_res];
        let icon_id = (i + 1) as u16;
        // RT_ICON = 3
        write_res_entry(&mut res, 3, icon_id, img);
        // First 12 bytes of ICONDIRENTRY + u16 nID
        group.extend_from_slice(&ico[off..off + 12]);
        group.extend_from_slice(&icon_id.to_le_bytes());
    }
    // RT_GROUP_ICON = 14, ID = 1
    write_res_entry(&mut res, 14, 1, &group);

    fs::write(res_path, res).expect("write eniu_icon.res");
}

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/eniu.ico");

    let manifest = Path::new("app.manifest")
        .canonicalize()
        .expect("app.manifest missing");
    let path_str = manifest.to_string_lossy();
    let clean_manifest = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{clean_manifest}");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("eniu_icon.res");
    build_icon_res(Path::new("assets/eniu.ico"), &res_path);
    println!("cargo:rustc-link-arg={}", res_path.display());
}
