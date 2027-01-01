//! Compile the pinned Catppuccin mappings into a renderer-independent icon index
//! and fetch/verify Morino's bundled fonts from `fonts.json` into a shared cache.
use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    time::Duration,
};

use flate2::read::DeflateDecoder;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use ureq::ResponseExt as _;

const ROOT: &str = "../../assets/icons/catppuccin";
const FONT_MANIFEST: &str = "fonts.json";
const MAX_DIRECT_FONT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZIP_ARCHIVE_BYTES: u64 = 200 * 1024 * 1024;
const ZIP_EOCD_TAIL_BYTES: u64 = 65_557;
const ZIP_LOCAL_EXTRA_SLACK: u64 = 1024;

#[derive(Deserialize)]
struct Pack {
    themes: Vec<Theme>,
}

#[derive(Deserialize)]
struct Theme {
    name: String,
    directory_icons: Folder,
    named_directory_icons: BTreeMap<String, Folder>,
    file_stems: BTreeMap<String, String>,
    file_suffixes: BTreeMap<String, String>,
    file_icons: BTreeMap<String, FileIcon>,
}

#[derive(Deserialize)]
struct Folder {
    collapsed: String,
    expanded: String,
}

#[derive(Deserialize)]
struct FileIcon {
    path: String,
}

#[derive(Deserialize)]
struct FontManifest {
    version: u32,
    fonts: Vec<FontSpec>,
}

#[derive(Clone, Deserialize)]
struct FontSpec {
    file: String,
    family: String,
    size: u64,
    sha256: String,
    url: String,
    zip_entry: Option<String>,
}

#[derive(Clone, Copy)]
struct ZipEntryInfo {
    method: u16,
    comp_size: u64,
    uncomp_size: u64,
    local_off: u64,
    name_len: u64,
}

fn svg_name(path: &str, flavor: &str) -> String {
    let name = path
        .strip_prefix(&format!("./icons/{flavor}/"))
        .filter(|name| !name.contains(['/', '\\']) && name.ends_with(".svg"))
        .unwrap_or_else(|| panic!("unexpected Catppuccin icon path: {path}"));
    name.to_owned()
}

#[derive(Debug, Eq, PartialEq)]
struct Index {
    files: BTreeMap<String, String>,
    folders: BTreeMap<String, (String, String)>,
    default_folder: (String, String),
}

impl Index {
    fn from_theme(theme: &Theme, flavor: &str) -> Self {
        // A stem entry takes precedence if the same key also occurs in the suffix table.
        let files = theme
            .file_suffixes
            .iter()
            .chain(&theme.file_stems)
            .map(|(key, id)| {
                let path = &theme.file_icons[id].path;
                (key.clone(), svg_name(path, flavor))
            })
            .collect();
        let folder = |icon: &Folder| {
            (
                svg_name(&icon.collapsed, flavor),
                svg_name(&icon.expanded, flavor),
            )
        };
        Self {
            files,
            folders: theme
                .named_directory_icons
                .iter()
                .map(|(name, art)| (name.clone(), folder(art)))
                .collect(),
            default_folder: folder(&theme.directory_icons),
        }
    }
}

fn artwork(flavor: &str) -> Vec<String> {
    let directory = Path::new(ROOT).join("icons").join(flavor);
    println!("cargo:rerun-if-changed={}", directory.display());
    let mut files: Vec<_> = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .map(|entry| {
            let entry = entry.expect("read Catppuccin directory entry");
            let name = entry.file_name().into_string().expect("UTF-8 SVG filename");
            assert!(
                name.ends_with(".svg") && entry.file_type().expect("SVG file type").is_file(),
                "unexpected Catppuccin asset: {}",
                entry.path().display()
            );
            name
        })
        .collect();
    files.sort_unstable();
    files
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    hex
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn env_flag(name: &str) -> bool {
    non_empty_env(name)
        .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "1" | "true"))
}

fn resolve_font_cache_dir(out_dir: &Path) -> (PathBuf, bool) {
    let (candidate, explicit) = if let Some(explicit) = non_empty_env("MORINO_FONT_CACHE_DIR") {
        (PathBuf::from(explicit), true)
    } else if let Some(xdg) = non_empty_env("XDG_CACHE_HOME") {
        (PathBuf::from(xdg).join("morino/fonts"), false)
    } else if let Some(local) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        (PathBuf::from(local).join("morino/fonts"), false)
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        (PathBuf::from(home).join(".cache/morino/fonts"), false)
    } else {
        (out_dir.join("morino-fonts"), false)
    };
    if ensure_writable_dir(&candidate) {
        return (candidate, explicit);
    }
    let fallback = out_dir.join("morino-fonts");
    fs::create_dir_all(&fallback).unwrap_or_else(|e| {
        panic!(
            "failed to create font cache dir {}: {e}",
            fallback.display()
        )
    });
    (fallback, false)
}

fn ensure_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-probe-{}", std::process::id()));
    if fs::write(&probe, b"").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn verify_bytes(spec: &FontSpec, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 != spec.size {
        return Err(format!(
            "font {} size mismatch: expected {} bytes, got {}",
            spec.file,
            spec.size,
            bytes.len()
        ));
    }
    let actual = sha256_hex(bytes);
    if actual != spec.sha256 {
        return Err(format!(
            "font {} SHA-256 mismatch: expected {}, got {}",
            spec.file, spec.sha256, actual
        ));
    }
    Ok(())
}

fn is_valid_cached_file(path: &Path, stamp: &Path, spec: &FontSpec) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() != spec.size {
        return false;
    }
    if let Ok(text) = fs::read_to_string(stamp)
        && text.trim() == spec.size.to_string()
    {
        return true;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    if verify_bytes(spec, &bytes).is_ok() {
        let _ = fs::write(stamp, spec.size.to_string());
        true
    } else {
        false
    }
}

fn atomic_write_verified(dir: &Path, path: &Path, stamp: &Path, spec: &FontSpec, bytes: &[u8]) {
    verify_bytes(spec, bytes).unwrap_or_else(|e| panic!("{e}"));
    fs::create_dir_all(dir)
        .unwrap_or_else(|e| panic!("create font cache dir {}: {e}", dir.display()));
    let tmp = dir.join(format!(".{}.tmp.{}", spec.file, std::process::id()));
    fs::write(&tmp, bytes).unwrap_or_else(|e| panic!("write temp font {}: {e}", tmp.display()));
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        if is_valid_cached_file(path, stamp, spec) {
            return;
        }
        panic!(
            "rename temp font {} -> {}: {err}",
            tmp.display(),
            path.display()
        );
    }
    let _ = fs::write(stamp, spec.size.to_string());
}

fn make_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(ureq::Proxy::try_from_env())
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(180)))
        .build()
        .into()
}

fn fetch_direct(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut resp = agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("GET {url}: HTTP {status}"));
    }
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("read body from {url}: {e}"))
}

fn fetch_range(
    agent: &ureq::Agent,
    url: &str,
    start: u64,
    end_inclusive: u64,
    limit: u64,
) -> Result<(u16, Vec<u8>), String> {
    let mut resp = agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .header("Range", format!("bytes={start}-{end_inclusive}"))
        .call()
        .map_err(|e| format!("GET Range {start}-{end_inclusive} {url}: {e}"))?;
    let status = resp.status().as_u16();
    if status != 206 && status != 200 {
        return Err(format!("GET Range {url}: HTTP {status}"));
    }
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| format!("read range body from {url}: {e}"))?;
    Ok((status, bytes))
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16, String> {
    let slice: [u8; 2] = buf
        .get(off..off + 2)
        .ok_or_else(|| format!("truncated zip u16 at offset {off}"))?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(slice))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, String> {
    let slice: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or_else(|| format!("truncated zip u32 at offset {off}"))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(slice))
}

fn parse_eocd(tail: &[u8]) -> Result<(u64, u64), String> {
    let Some(pos) = tail.windows(4).rposition(|w| w == b"PK\x05\x06") else {
        return Err("missing ZIP end-of-central-directory record".to_owned());
    };
    let cd_size = u64::from(read_u32_le(tail, pos + 12)?);
    let cd_off = u64::from(read_u32_le(tail, pos + 16)?);
    if cd_size == u64::from(u32::MAX) || cd_off == u64::from(u32::MAX) {
        return Err("ZIP64 archives are not supported".to_owned());
    }
    Ok((cd_off, cd_size))
}

fn parse_central_dir(cd: &[u8]) -> Result<BTreeMap<String, ZipEntryInfo>, String> {
    let mut entries = BTreeMap::new();
    let mut pos = 0usize;
    while pos < cd.len() {
        if cd.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            return Err(format!("invalid ZIP central directory signature at {pos}"));
        }
        let method = read_u16_le(cd, pos + 10)?;
        let comp_size = u64::from(read_u32_le(cd, pos + 20)?);
        let uncomp_size = u64::from(read_u32_le(cd, pos + 24)?);
        let name_len = usize::from(read_u16_le(cd, pos + 28)?);
        let extra_len = usize::from(read_u16_le(cd, pos + 30)?);
        let comment_len = usize::from(read_u16_le(cd, pos + 32)?);
        let local_off = u64::from(read_u32_le(cd, pos + 42)?);
        let name_bytes = cd
            .get(pos + 46..pos + 46 + name_len)
            .ok_or_else(|| format!("truncated ZIP entry name at {pos}"))?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|e| format!("non-UTF-8 ZIP entry name: {e}"))?
            .to_owned();
        entries.insert(
            name,
            ZipEntryInfo {
                method,
                comp_size,
                uncomp_size,
                local_off,
                name_len: name_len as u64,
            },
        );
        pos += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

fn decompress_zip_entry(entry: ZipEntryInfo, comp_data: &[u8]) -> Result<Vec<u8>, String> {
    let out = match entry.method {
        0 => comp_data.to_vec(),
        8 => {
            let mut decoder = DeflateDecoder::new(comp_data);
            let mut decoded = Vec::with_capacity(entry.uncomp_size as usize);
            decoder
                .read_to_end(&mut decoded)
                .map_err(|e| format!("inflate ZIP entry: {e}"))?;
            decoded
        }
        other => return Err(format!("unsupported ZIP compression method {other}")),
    };
    if out.len() as u64 != entry.uncomp_size {
        return Err(format!(
            "ZIP entry size mismatch: expected {}, got {}",
            entry.uncomp_size,
            out.len()
        ));
    }
    Ok(out)
}

fn extract_from_full_zip(
    zip: &[u8],
    specs: &[&FontSpec],
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let tail_start = zip.len().saturating_sub(ZIP_EOCD_TAIL_BYTES as usize);
    let (cd_off, cd_size) = parse_eocd(&zip[tail_start..])?;
    let cd_start = cd_off as usize;
    let cd_end = cd_start
        .checked_add(cd_size as usize)
        .ok_or("ZIP central directory overflow")?;
    let cd = zip
        .get(cd_start..cd_end)
        .ok_or("ZIP central directory out of bounds")?;
    let entries = parse_central_dir(cd)?;
    let mut results = Vec::with_capacity(specs.len());
    for spec in specs {
        let entry_name = spec.zip_entry.as_deref().unwrap();
        let entry = *entries
            .get(entry_name)
            .ok_or_else(|| format!("ZIP archive missing entry {entry_name}"))?;
        let off = entry.local_off as usize;
        if zip.get(off..off + 4) != Some(b"PK\x03\x04") {
            return Err(format!("invalid local header for {entry_name}"));
        }
        let ln = usize::from(read_u16_le(zip, off + 26)?);
        let le = usize::from(read_u16_le(zip, off + 28)?);
        let data_start = off + 30 + ln + le;
        let data_end = data_start
            .checked_add(entry.comp_size as usize)
            .ok_or("ZIP local entry overflow")?;
        let comp = zip
            .get(data_start..data_end)
            .ok_or_else(|| format!("ZIP entry {entry_name} out of bounds"))?;
        let raw = decompress_zip_entry(entry, comp)?;
        verify_bytes(spec, &raw)?;
        results.push((spec.file.clone(), raw));
    }
    Ok(results)
}

fn fetch_zip_entries(
    agent: &ureq::Agent,
    url: &str,
    specs: &[&FontSpec],
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let head = agent
        .head(url)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|e| format!("HEAD {url}: {e}"))?;
    let final_url = head.get_uri().to_string();
    let total_len = head
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let Some(total_len) = total_len.filter(|&n| n > 22) else {
        let zip = fetch_direct(agent, &final_url, MAX_ZIP_ARCHIVE_BYTES)?;
        return extract_from_full_zip(&zip, specs);
    };

    let tail_start = total_len.saturating_sub(ZIP_EOCD_TAIL_BYTES);
    let (tail_status, tail) = fetch_range(
        agent,
        &final_url,
        tail_start,
        total_len - 1,
        MAX_ZIP_ARCHIVE_BYTES,
    )?;
    if tail_status == 200 {
        return extract_from_full_zip(&tail, specs);
    }
    let (cd_off, cd_size) = parse_eocd(&tail)?;
    let (cd_status, cd) = fetch_range(
        agent,
        &final_url,
        cd_off,
        cd_off + cd_size - 1,
        MAX_ZIP_ARCHIVE_BYTES,
    )?;
    if cd_status == 200 {
        return extract_from_full_zip(&cd, specs);
    }
    let entries = parse_central_dir(&cd)?;

    let mut results = Vec::with_capacity(specs.len());
    for spec in specs {
        let entry_name = spec.zip_entry.as_deref().unwrap();
        let entry = *entries
            .get(entry_name)
            .ok_or_else(|| format!("ZIP archive {url} missing entry {entry_name}"))?;
        let rough_end =
            (entry.local_off + 30 + entry.name_len + ZIP_LOCAL_EXTRA_SLACK + entry.comp_size)
                .min(total_len)
                - 1;
        let (status, mut buf) = fetch_range(
            agent,
            &final_url,
            entry.local_off,
            rough_end,
            MAX_ZIP_ARCHIVE_BYTES,
        )?;
        if status == 200 {
            return extract_from_full_zip(&buf, specs);
        }
        if buf.get(..4) != Some(b"PK\x03\x04") {
            return Err(format!("invalid local header for {entry_name} in {url}"));
        }
        let ln = usize::from(read_u16_le(&buf, 26)?);
        let le = usize::from(read_u16_le(&buf, 28)?);
        let needed = 30 + ln + le + entry.comp_size as usize;
        if buf.len() < needed {
            let extra_start = entry.local_off + buf.len() as u64;
            let extra_end = entry.local_off + needed as u64 - 1;
            let (_, more) = fetch_range(
                agent,
                &final_url,
                extra_start,
                extra_end,
                MAX_ZIP_ARCHIVE_BYTES,
            )?;
            buf.extend_from_slice(&more);
        }
        let comp = buf
            .get(30 + ln + le..needed)
            .ok_or_else(|| format!("short read for ZIP entry {entry_name} in {url}"))?;
        let raw = decompress_zip_entry(entry, comp)?;
        verify_bytes(spec, &raw)?;
        results.push((spec.file.clone(), raw));
    }
    Ok(results)
}

fn generate_bundled_fonts(out_dir: &Path) {
    println!("cargo:rerun-if-changed={FONT_MANIFEST}");
    println!("cargo:rerun-if-env-changed=MORINO_FONT_CACHE_DIR");
    println!("cargo:rerun-if-env-changed=MORINO_FONT_BASE_URL");
    println!("cargo:rerun-if-env-changed=MORINO_FONTS_OFFLINE");

    let manifest: FontManifest = serde_json::from_slice(
        &fs::read(FONT_MANIFEST).unwrap_or_else(|e| panic!("read {FONT_MANIFEST}: {e}")),
    )
    .unwrap_or_else(|e| panic!("parse {FONT_MANIFEST}: {e}"));
    assert_eq!(
        manifest.version, 1,
        "unsupported {FONT_MANIFEST} schema version: {}",
        manifest.version
    );

    let (cache_dir, explicit_cache) = resolve_font_cache_dir(out_dir);
    let mut resolved: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut missing: Vec<&FontSpec> = Vec::new();

    for spec in &manifest.fonts {
        let entry_dir = cache_dir.join(&spec.sha256);
        let target = entry_dir.join(&spec.file);
        let stamp = entry_dir.join(format!("{}.ok", spec.file));
        if is_valid_cached_file(&target, &stamp, spec) {
            resolved.insert(spec.file.clone(), target);
            continue;
        }
        if explicit_cache {
            let flat = cache_dir.join(&spec.file);
            if let Ok(bytes) = fs::read(&flat)
                && verify_bytes(spec, &bytes).is_ok()
            {
                atomic_write_verified(&entry_dir, &target, &stamp, spec, &bytes);
                resolved.insert(spec.file.clone(), target);
                continue;
            }
        }
        missing.push(spec);
    }

    if !missing.is_empty() {
        if env_flag("MORINO_FONTS_OFFLINE") {
            let names: Vec<_> = missing.iter().map(|s| s.file.as_str()).collect();
            panic!(
                "MORINO_FONTS_OFFLINE is set, but cached fonts are missing in {}: {}. \
                 Populate MORINO_FONT_CACHE_DIR or unset MORINO_FONTS_OFFLINE.",
                cache_dir.display(),
                names.join(", ")
            );
        }

        let agent = make_agent();
        if let Some(base_url) = non_empty_env("MORINO_FONT_BASE_URL") {
            let base = base_url.trim_end_matches('/');
            for spec in missing {
                let url = format!("{base}/{}", spec.file);
                let bytes = fetch_direct(&agent, &url, MAX_DIRECT_FONT_BYTES)
                    .unwrap_or_else(|e| panic!("failed to fetch {}: {e}", spec.file));
                let entry_dir = cache_dir.join(&spec.sha256);
                let target = entry_dir.join(&spec.file);
                let stamp = entry_dir.join(format!("{}.ok", spec.file));
                atomic_write_verified(&entry_dir, &target, &stamp, spec, &bytes);
                resolved.insert(spec.file.clone(), target);
            }
        } else {
            let mut zip_groups: BTreeMap<&str, Vec<&FontSpec>> = BTreeMap::new();
            for spec in missing {
                if spec.zip_entry.is_some() {
                    zip_groups.entry(&spec.url).or_default().push(spec);
                } else {
                    let bytes = fetch_direct(&agent, &spec.url, MAX_DIRECT_FONT_BYTES)
                        .unwrap_or_else(|e| panic!("failed to fetch {}: {e}", spec.file));
                    let entry_dir = cache_dir.join(&spec.sha256);
                    let target = entry_dir.join(&spec.file);
                    let stamp = entry_dir.join(format!("{}.ok", spec.file));
                    atomic_write_verified(&entry_dir, &target, &stamp, spec, &bytes);
                    resolved.insert(spec.file.clone(), target);
                }
            }
            for (url, specs) in zip_groups {
                let extracted = fetch_zip_entries(&agent, url, &specs)
                    .unwrap_or_else(|e| panic!("failed to fetch fonts from {url}: {e}"));
                let by_file: BTreeMap<_, _> =
                    specs.into_iter().map(|s| (s.file.as_str(), s)).collect();
                for (file, bytes) in extracted {
                    let spec = by_file[file.as_str()];
                    let entry_dir = cache_dir.join(&spec.sha256);
                    let target = entry_dir.join(&spec.file);
                    let stamp = entry_dir.join(format!("{}.ok", spec.file));
                    atomic_write_verified(&entry_dir, &target, &stamp, spec, &bytes);
                    resolved.insert(spec.file.clone(), target);
                }
            }
        }
    }

    let mut code =
        String::from("pub const BUNDLED_FONT_ASSETS: &[::nsh_core::element::AssetFile] = &[\n");
    for spec in &manifest.fonts {
        let path = &resolved[&spec.file];
        println!("cargo:rerun-if-changed={}", path.display());
        let uri = format!("asset:/@morino-ui-kit/fonts/{}", spec.file);
        let source = path
            .to_str()
            .unwrap_or_else(|| panic!("non-UTF-8 font cache path: {}", path.display()));
        writeln!(code, "    ::nsh_core::element::AssetFile {{").unwrap();
        writeln!(code, "        uri: {uri:?},").unwrap();
        writeln!(
            code,
            "        source: ::nsh_core::__asset_source!({source:?}),"
        )
        .unwrap();
        writeln!(code, "        kind: ::nsh_core::element::AssetKind::Font,").unwrap();
        writeln!(code, "    }},").unwrap();
    }
    code.push_str("];\n\n");
    code.push_str("#[cfg(test)]\npub const BUNDLED_FONT_FILES: &[(&str, &str, &str)] = &[\n");
    for spec in &manifest.fonts {
        let path = &resolved[&spec.file];
        let source = path.to_str().unwrap();
        writeln!(
            code,
            "    ({:?}, {:?}, {:?}),",
            spec.file, spec.family, source
        )
        .unwrap();
    }
    code.push_str("];\n");
    fs::write(out_dir.join("bundled_fonts.rs"), code).expect("write bundled_fonts.rs");
}

fn main() {
    let manifest = Path::new(ROOT).join("icon_themes/catppuccin-icons.json");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let pack: Pack = serde_json::from_slice(&fs::read(manifest).expect("read Catppuccin theme"))
        .expect("parse Catppuccin theme");
    let theme = |name| {
        pack.themes
            .iter()
            .find(|theme| theme.name == name)
            .expect("Catppuccin theme")
    };
    let index = Index::from_theme(theme("Catppuccin Latte"), "latte");
    assert_eq!(index, Index::from_theme(theme("Catppuccin Mocha"), "mocha"));
    let files = artwork("latte");
    assert_eq!(files, artwork("mocha"));
    let id = |name: &str| {
        files
            .binary_search_by(|file| file.as_str().cmp(name))
            .unwrap_or_else(|_| panic!("missing Catppuccin icon: {name}"))
    };

    let mut code = String::from("static DRAWINGS: &[Flavors] = &[\n");
    for file in &files {
        let latte = format!("/{ROOT}/icons/latte/{file}");
        let mocha = format!("/{ROOT}/icons/mocha/{file}");
        writeln!(code, "    Flavors {{ latte: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {latte:?})), mocha: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {mocha:?})) }},").unwrap();
    }
    code.push_str("];\nstatic FILES: &[(&str, usize)] = &[\n");
    for (key, file) in index.files {
        writeln!(code, "    ({key:?}, {}),", id(&file)).unwrap();
    }
    code.push_str("];\nstatic FOLDERS: &[(&str, (usize, usize))] = &[\n");
    for (name, (closed, open)) in index.folders {
        writeln!(code, "    ({name:?}, ({}, {})),", id(&closed), id(&open)).unwrap();
    }
    code.push_str("];\n");
    writeln!(code, "const DEFAULT_FILE: usize = {};", id("_file.svg")).unwrap();
    writeln!(
        code,
        "const DEFAULT_FOLDER: (usize, usize) = ({}, {});",
        id(&index.default_folder.0),
        id(&index.default_folder.1)
    )
    .unwrap();
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    fs::write(output.join("catppuccin.rs"), code).expect("write Catppuccin index");
    generate_bundled_fonts(&output);
}
