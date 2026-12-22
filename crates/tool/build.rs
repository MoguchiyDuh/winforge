use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "src/schema.rs"]
#[allow(dead_code)]
mod schema;

#[path = "src/validate.rs"]
#[allow(dead_code)]
mod validate;

use schema::AppGroup;
use validate::PackFile;

fn main() {
    let manifest =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| String::from(".")));
    let packs = list_files(&manifest.join("packs"), "toml");
    let apps = list_files(&manifest.join("apps"), "toml");
    let assets = list_files(&manifest.join("assets"), "");
    let scripts = list_files(&manifest.join("scripts"), "ps1");
    let mut errors = Vec::new();
    let mut names = Vec::new();
    let mut loaded = Vec::new();
    for path in &packs {
        let name = file_name(path);
        let Ok(text) =
            fs::read_to_string(path).map_err(|err| errors.push(format!("{name}: {err}")))
        else {
            continue;
        };
        match validate::load(&name, &text) {
            Ok(pack) => {
                names.push(name);
                loaded.push(pack);
            }
            Err(err) => errors.push(err),
        }
    }
    let assets_dir = manifest.join("assets");
    let asset_exists = |name: &str| assets_dir.join(name).is_file();
    let files = loaded
        .iter()
        .zip(&names)
        .map(|(pack, name)| PackFile {
            name: name.as_str(),
            pack,
        })
        .collect::<Vec<PackFile<'_>>>();
    errors.extend(validate::validate(&files, &asset_exists));
    for path in &apps {
        let Ok(text) = fs::read_to_string(path)
            .map_err(|err| errors.push(format!("{}: {err}", path.display())))
        else {
            continue;
        };
        let group = match toml::from_str::<AppGroup>(&text) {
            Ok(group) => group,
            Err(err) => {
                errors.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        if group.app.is_empty() {
            errors.push(format!("{} app group has no apps", path.display()));
        }
        for app in &group.app {
            let len = app.desc.chars().count();
            if app.desc.trim().is_empty() {
                errors.push(format!(
                    "{} app '{}': desc must not be empty",
                    path.display(),
                    app.id
                ));
            } else if app.desc.contains('\n') || app.desc.contains('\r') {
                errors.push(format!(
                    "{} app '{}': desc must be a single line",
                    path.display(),
                    app.id
                ));
            } else if len > 80 {
                errors.push(format!(
                    "{} app '{}': desc is {len} characters, the limit is 80",
                    path.display(),
                    app.id
                ));
            }
        }
    }
    let mas_dir = manifest
        .join("mas")
        .join("MAS")
        .join("All-In-One-Version-KL");
    let mas_cmd_path = mas_dir.join("MAS_AIO.cmd");
    let mas_bytes = fs::read(&mas_cmd_path).unwrap_or_default();
    let crlf_ok = mas_bytes.windows(2).any(|pair| pair == *b"\r\n");
    if !crlf_ok {
        errors.push(format!(
            "{}: MAS_AIO.cmd must have CRLF line endings",
            mas_cmd_path.display()
        ));
    }
    if !errors.is_empty() {
        errors
            .iter()
            .for_each(|error| eprintln!("winforge data error: {error}"));
        panic!(
            "winforge data validation failed with {} error(s)",
            errors.len()
        );
    }
    write_embeds(&packs, &apps, &assets, &scripts, &mas_dir);
    println!("cargo:rerun-if-changed=build.rs");
    for dir in ["packs", "apps", "assets", "scripts", "mas"] {
        println!("cargo:rerun-if-changed={dir}");
    }
}

fn file_name(path: &Path) -> String {
    return path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
}

fn list_files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut files = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file() && (ext.is_empty() || path.extension().is_some_and(|e| e == ext))
        })
        .collect::<Vec<PathBuf>>();
    files.sort();
    return files;
}

fn write_embeds(
    packs: &[PathBuf],
    apps: &[PathBuf],
    assets: &[PathBuf],
    scripts: &[PathBuf],
    mas: &Path,
) {
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_else(|_| String::from("out")));
    let mut code = String::new();
    for (name, kind, mac, files, stem) in [
        ("PACK_FILES", "&str", "include_str", packs, true),
        ("APP_FILES", "&str", "include_str", apps, true),
        ("ASSET_FILES", "&[u8]", "include_bytes", assets, false),
        ("SCRIPT_FILES", "&str", "include_str", scripts, false),
    ] {
        code.push_str(&format!("pub const {name}: &[(&str, {kind})] = &[\n"));
        for path in files {
            let key = if stem {
                path.file_stem()
            } else {
                path.file_name()
            }
            .unwrap()
            .to_string_lossy();
            code.push_str(&format!(
                "    ({}, {}!({})),\n",
                rust_str(&key),
                mac,
                rust_str(&path.to_string_lossy().replace('\\', "/"))
            ));
        }
        code.push_str("];\n");
    }
    {
        let (name, file) = ("MAS_CMD", "MAS_AIO.cmd");
        let path = mas.join(file).to_string_lossy().replace('\\', "/");
        code.push_str(&format!(
            "pub const {name}: &[u8] = include_bytes!({});\n",
            rust_str(&path)
        ));
    }
    if fs::write(out_dir.join("embeds.rs"), code).is_err() {
        panic!("build.rs: cannot write embeds.rs to {}", out_dir.display());
    }
}

fn rust_str(value: &str) -> String {
    return format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
}
