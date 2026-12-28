use super::*;
use std::io::Write;
pub type Files = BTreeMap<String, String>;
pub fn valid(id: &str) -> Result<&str> {
    ensure!(
        !id.is_empty()
            && id.len() <= 200
            && id.trim() == id
            && !matches!(
                id.to_ascii_uppercase().as_str(),
                "CON" | "PRN" | "AUX" | "NUL"
            )
            && !["COM", "LPT"].iter().any(|prefix| id
                .to_ascii_uppercase()
                .strip_prefix(prefix)
                .is_some_and(|n| matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )))
            && id.chars().all(|c| c.is_alphanumeric()
                || matches!(
                    c,
                    '_' | '-'
                        | ' '
                        | '　'
                        | '・'
                        | '（'
                        | '）'
                        | '('
                        | ')'
                        | '゙'
                        | '゚'
                        | '〜'
                        | '＆'
                        | '＋'
                        | '：'
                )),
        "invalid id '{id}'"
    );
    Ok(id)
}
fn path(root: &Path, name: &str) -> Result<PathBuf> {
    if !matches!(
        name,
        "main.luau" | "dashboard.luau" | "devices.toml" | "virtual.toml"
    ) {
        let (dir, base) = name.split_once('/').context("invalid path")?;
        let (id, ext) = base.rsplit_once('.').context("invalid extension")?;
        valid(id)?;
        ensure!(
            matches!(
                (dir, ext),
                ("presets", "luau" | "toml") | ("scenes", "toml") | ("composites", "toml")
            ),
            "invalid path"
        );
        ensure!(!root.join(dir).is_symlink(), "symlink not allowed");
    }
    let p = root.join(name);
    ensure!(!p.is_symlink(), "symlink not allowed");
    Ok(p)
}
pub fn exists(root: &Path, name: &str) -> Result<bool> {
    Ok(path(root, name)?.try_exists()?)
}
pub fn read(root: &Path, name: &str) -> Result<String> {
    let p = path(root, name)?;
    let meta = p.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 512 * 1024,
        "invalid file {name}"
    );
    Ok(fs::read_to_string(p)?)
}
pub fn collect(root: &Path) -> Result<Files> {
    let mut f = Files::new();
    for name in [
        "main.luau",
        "devices.toml",
        "virtual.toml",
        "dashboard.luau",
    ] {
        if name == "main.luau" || root.join(name).exists() {
            f.insert(name.into(), read(root, name)?);
        }
    }
    let mut size = 0;
    for dir in ["presets", "scenes", "composites"] {
        let p = root.join(dir);
        if !p.exists() {
            continue;
        }
        ensure!(!p.is_symlink(), "symlink not allowed");
        for entry in fs::read_dir(p)? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| anyhow!("invalid filename"))?;
            if name.starts_with('.') || !(name.ends_with(".luau") || name.ends_with(".toml")) {
                continue;
            }
            let key = format!("{dir}/{name}");
            let src = read(root, &key)?;
            size += src.len();
            ensure!(size <= 4 * 1024 * 1024 && f.len() < 256, "config too large");
            f.insert(key, src);
        }
    }
    Ok(f)
}
fn prepare(p: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let parent = p.parent().context("missing parent")?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}
pub fn atomic(p: &Path, bytes: &[u8]) -> Result<()> {
    prepare(p, bytes)?.persist(p)?;
    Ok(())
}
pub fn hash(source: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(source.as_bytes()))
}
fn verify(root: &Path, name: &str, expected: &str) -> Result<()> {
    ensure!(
        read(root, name).is_ok_and(|src| hash(&src) == expected),
        "conflict: {name} changed on disk, read it again"
    );
    Ok(())
}
pub fn put(root: &Path, name: &str, src: &str, expected: Option<&str>) -> Result<()> {
    let p = path(root, name)?;
    ensure!(src.len() <= 512 * 1024, "file too large");
    if name.starts_with("composites/") {
        let d = crate::library::parse_device(src)?;
        ensure!(
            crate::library::path(&d) == name,
            "composite filename must match ID and revision"
        );
        ensure!(
            expected.is_none(),
            "conflict: save a new revision instead of replacing a definition"
        );
    }
    let tmp = prepare(&p, src.as_bytes())?;
    if let Some(token) = expected {
        verify(root, name, token)?;
        tmp.persist(&p)?;
    } else {
        ensure!(
            !p.exists(),
            "conflict: {name} exists, supply hash from source.read"
        );
        tmp.persist_noclobber(&p)?;
    }
    Ok(())
}
pub fn delete(root: &Path, name: &str, expected: &str) -> Result<()> {
    verify(root, name, expected)?;
    remove(root, name)
}
pub fn write(root: &Path, name: &str, src: &str, replace: bool) -> Result<()> {
    let p = path(root, name)?;
    ensure!(replace || !p.exists(), "file exists: {name}");
    ensure!(src.len() <= 512 * 1024, "file too large");
    if replace {
        atomic(&p, src.as_bytes())
    } else {
        put(root, name, src, None)
    }
}
pub fn remove(root: &Path, name: &str) -> Result<()> {
    Ok(fs::remove_file(path(root, name)?)?)
}
pub fn init(root: &Path) -> Result<()> {
    for (name, source) in [
        (
            "main.luau",
            "return { select = function(ctx) return ctx:scene(\"desk\") end }\n",
        ),
        ("presets/record.luau", include_str!("record.luau")),
        ("presets/voice.luau", include_str!("voice.luau")),
        (
            "scenes/desk.toml",
            "preset = \"voice\"\nversion = 1\n\n[params]\nformant = 1.5\n",
        ),
    ] {
        if !root.join(name).exists() {
            write(root, name, source, false)?
        }
    }
    Ok(())
}

// A reference can be in an inactive preset, an accepted snapshot, a saved
// scene, or a live edit which has not yet been committed to a scene.
pub(super) fn allow_delete(root: &Path, name: &str, model: &Model, snapshot: &Value) -> Result<()> {
    if !name.starts_with("composites/") {
        return Ok(());
    }
    let disk = collect(root)?;
    let mut hashes = vec![hash(disk.get(name).context("missing composite")?)];
    if let Some(accepted) = model.files.get(name) {
        hashes.push(hash(accepted))
    }
    for (file, source) in disk.iter().chain(&model.files) {
        if file != name && hashes.iter().any(|h| source.contains(h)) {
            bail!("conflict: definition used by {file}");
        }
    }
    let edits = serde_json::to_string(&model.fx)?;
    ensure!(
        !hashes.iter().any(|h| edits.contains(h)),
        "conflict: definition in use by live edits"
    );
    let in_use = |fx: &Value| {
        let d = &fx["definition"];
        d["id"]
            .as_str()
            .is_some_and(|id| format!("composites/{id}-{}.toml", d["revision"]) == name)
    };
    let g = &snapshot["graph"];
    ensure!(
        !g["routes"]
            .as_array()
            .is_some_and(|rs| rs.iter().any(|r| in_use(&r["composite"])))
            && !g["output_fx"]
                .as_object()
                .is_some_and(|fx| fx.values().any(in_use)),
        "conflict: definition still active"
    );
    Ok(())
}
