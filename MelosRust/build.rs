use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=assets/melos.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    let res_path = out_dir.join("melos.res");
    let res_bytes = build_windows_res(Path::new("assets/melos.ico"));
    fs::write(&res_path, res_bytes).expect("failed to write melos.res");
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

fn push_align4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn push_utf16_nul(buf: &mut Vec<u8>, s: &str) {
    for u in s.encode_utf16() {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
}

fn append_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, lang: u16, data: &[u8]) {
    let mut hdr = Vec::with_capacity(32);
    hdr.extend_from_slice(&(data.len() as u32).to_le_bytes());
    hdr.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    // TYPE ordinal
    hdr.extend_from_slice(&0xFFFFu16.to_le_bytes());
    hdr.extend_from_slice(&res_type.to_le_bytes());
    // NAME ordinal
    hdr.extend_from_slice(&0xFFFFu16.to_le_bytes());
    hdr.extend_from_slice(&res_id.to_le_bytes());
    hdr.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    hdr.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags (MOVEABLE | PURE)
    hdr.extend_from_slice(&lang.to_le_bytes()); // LanguageId
    hdr.extend_from_slice(&0u32.to_le_bytes()); // Version
    hdr.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    debug_assert_eq!(hdr.len(), 32);

    out.extend_from_slice(&hdr);
    out.extend_from_slice(data);
    push_align4(out);
}

fn read_u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn append_ico_resources(out: &mut Vec<u8>, ico_path: &Path) {
    let ico = fs::read(ico_path).expect("failed to read assets/melos.ico");
    assert!(ico.len() >= 6, "melos.ico too short");
    let count = read_u16_le(&ico, 4) as usize;
    assert!(count > 0 && ico.len() >= 6 + count * 16, "invalid melos.ico");

    // GRPICONDIR header (6 bytes) + N * GRPICONDIRENTRY (14 bytes)
    let mut grp = Vec::with_capacity(6 + count * 14);
    grp.extend_from_slice(&ico[0..6]);

    for i in 0..count {
        let e = &ico[6 + i * 16..6 + (i + 1) * 16];
        let bytes_in_res = read_u32_le(e, 8) as usize;
        let img_offset = read_u32_le(e, 12) as usize;
        assert!(
            img_offset + bytes_in_res <= ico.len(),
            "melos.ico image entry out of bounds"
        );
        let img_data = &ico[img_offset..img_offset + bytes_in_res];
        let icon_id = (i + 1) as u16;
        // RT_ICON = 3
        append_res_entry(out, 3, icon_id, 0x0409, img_data);

        // Copy first 12 bytes of ICONDIRENTRY, replace 4-byte offset with 2-byte nID
        grp.extend_from_slice(&e[0..12]);
        grp.extend_from_slice(&icon_id.to_le_bytes());
    }

    // RT_GROUP_ICON = 14, ID = 1
    append_res_entry(out, 14, 1, 0x0409, &grp);
}

fn parse_version_quad(ver: &str) -> [u16; 4] {
    let mut nums = ver
        .split(['.', '-', '+'])
        .take(3)
        .map(|p| p.parse::<u16>().unwrap_or(0))
        .collect::<Vec<_>>();
    while nums.len() < 4 {
        nums.push(0);
    }
    [nums[0], nums[1], nums[2], nums[3]]
}

fn build_version_string_block(key: &str, value: &str) -> Vec<u8> {
    let mut blk = Vec::new();
    blk.extend_from_slice(&0u16.to_le_bytes()); // wLength (patched at end)
    let val_words = value.encode_utf16().count() as u16 + 1;
    blk.extend_from_slice(&val_words.to_le_bytes()); // wValueLength (in WCHARs)
    blk.extend_from_slice(&1u16.to_le_bytes()); // wType = 1 (text)
    push_utf16_nul(&mut blk, key);
    push_align4(&mut blk);
    push_utf16_nul(&mut blk, value);
    let len = blk.len() as u16;
    blk[0..2].copy_from_slice(&len.to_le_bytes());
    blk
}

fn build_version_resource(ver_str: &str) -> Vec<u8> {
    let [v0, v1, v2, v3] = parse_version_quad(ver_str);
    let ver_ms = ((v0 as u32) << 16) | (v1 as u32);
    let ver_ls = ((v2 as u32) << 16) | (v3 as u32);
    let ver_dotted = format!("{v0}.{v1}.{v2}.{v3}");

    // StringTable ("040904B0")
    let pairs = [
        ("CompanyName", "Melos"),
        ("FileDescription", "Melos Music Player"),
        ("FileVersion", ver_dotted.as_str()),
        ("InternalName", "Melos"),
        ("OriginalFilename", "Melos.exe"),
        ("ProductName", "Melos"),
        ("ProductVersion", ver_dotted.as_str()),
    ];
    let mut str_table = Vec::new();
    str_table.extend_from_slice(&0u16.to_le_bytes()); // wLength
    str_table.extend_from_slice(&0u16.to_le_bytes()); // wValueLength
    str_table.extend_from_slice(&1u16.to_le_bytes()); // wType = 1
    push_utf16_nul(&mut str_table, "040904B0");
    push_align4(&mut str_table);
    for (k, v) in pairs {
        push_align4(&mut str_table);
        let child = build_version_string_block(k, v);
        str_table.extend_from_slice(&child);
    }
    let st_len = str_table.len() as u16;
    str_table[0..2].copy_from_slice(&st_len.to_le_bytes());

    // StringFileInfo
    let mut str_file_info = Vec::new();
    str_file_info.extend_from_slice(&0u16.to_le_bytes());
    str_file_info.extend_from_slice(&0u16.to_le_bytes());
    str_file_info.extend_from_slice(&1u16.to_le_bytes());
    push_utf16_nul(&mut str_file_info, "StringFileInfo");
    push_align4(&mut str_file_info);
    str_file_info.extend_from_slice(&str_table);
    let sfi_len = str_file_info.len() as u16;
    str_file_info[0..2].copy_from_slice(&sfi_len.to_le_bytes());

    // Var ("Translation")
    let mut var_blk = Vec::new();
    var_blk.extend_from_slice(&0u16.to_le_bytes());
    var_blk.extend_from_slice(&4u16.to_le_bytes()); // wValueLength = 4 bytes
    var_blk.extend_from_slice(&0u16.to_le_bytes()); // wType = 0 (binary)
    push_utf16_nul(&mut var_blk, "Translation");
    push_align4(&mut var_blk);
    var_blk.extend_from_slice(&0x0409u16.to_le_bytes());
    var_blk.extend_from_slice(&0x04B0u16.to_le_bytes());
    let vb_len = var_blk.len() as u16;
    var_blk[0..2].copy_from_slice(&vb_len.to_le_bytes());

    // VarFileInfo
    let mut var_file_info = Vec::new();
    var_file_info.extend_from_slice(&0u16.to_le_bytes());
    var_file_info.extend_from_slice(&0u16.to_le_bytes());
    var_file_info.extend_from_slice(&1u16.to_le_bytes());
    push_utf16_nul(&mut var_file_info, "VarFileInfo");
    push_align4(&mut var_file_info);
    var_file_info.extend_from_slice(&var_blk);
    let vfi_len = var_file_info.len() as u16;
    var_file_info[0..2].copy_from_slice(&vfi_len.to_le_bytes());

    // VS_VERSIONINFO root
    let mut root = Vec::new();
    root.extend_from_slice(&0u16.to_le_bytes()); // wLength
    root.extend_from_slice(&52u16.to_le_bytes()); // wValueLength = sizeof(VS_FIXEDFILEINFO)
    root.extend_from_slice(&0u16.to_le_bytes()); // wType = 0 (binary Value)
    push_utf16_nul(&mut root, "VS_VERSION_INFO");
    push_align4(&mut root);
    // VS_FIXEDFILEINFO (52 bytes)
    root.extend_from_slice(&0xFEEF04BDu32.to_le_bytes()); // dwSignature
    root.extend_from_slice(&0x00010000u32.to_le_bytes()); // dwStrucVersion
    root.extend_from_slice(&ver_ms.to_le_bytes());
    root.extend_from_slice(&ver_ls.to_le_bytes());
    root.extend_from_slice(&ver_ms.to_le_bytes());
    root.extend_from_slice(&ver_ls.to_le_bytes());
    root.extend_from_slice(&0x3Fu32.to_le_bytes()); // dwFileFlagsMask
    root.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlags
    root.extend_from_slice(&0x00040004u32.to_le_bytes()); // dwFileOS = VOS_NT_WINDOWS32
    root.extend_from_slice(&1u32.to_le_bytes()); // dwFileType = VFT_APP
    root.extend_from_slice(&0u32.to_le_bytes()); // dwFileSubtype
    root.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateMS
    root.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateLS
    push_align4(&mut root);
    root.extend_from_slice(&str_file_info);
    push_align4(&mut root);
    root.extend_from_slice(&var_file_info);
    let root_len = root.len() as u16;
    root[0..2].copy_from_slice(&root_len.to_le_bytes());
    root
}

fn build_windows_res(ico_path: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    // 32-byte Win32 .res empty resource header
    out.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ]);

    append_ico_resources(&mut out, ico_path);

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.0".to_string());
    let ver_data = build_version_resource(&pkg_ver);
    // RT_VERSION = 16, ID = 1
    append_res_entry(&mut out, 16, 1, 0x0409, &ver_data);

    let ver_parts: Vec<u16> = pkg_ver
        .split('.')
        .map(|s| {
            s.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u16>()
                .unwrap_or(0)
        })
        .collect();
    let manifest_ver = format!(
        "{}.{}.{}.{}",
        ver_parts.first().copied().unwrap_or(1),
        ver_parts.get(1).copied().unwrap_or(0),
        ver_parts.get(2).copied().unwrap_or(0),
        ver_parts.get(3).copied().unwrap_or(0),
    );
    let manifest_arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "amd64",
    };

    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="app.melos" version="{manifest_ver}" processorArchitecture="{manifest_arch}"/>
  <description>Melos Music Player</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    );
    // RT_MANIFEST = 24, ID = 1
    append_res_entry(&mut out, 24, 1, 0x0409, manifest.as_bytes());
    out
}
