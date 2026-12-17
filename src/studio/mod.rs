//! `fxraw studio` — a dedicated local Film Studio web app for giving photos
//! an authentic analog film look: Fuji in-camera recipes + 3D `.cube` LUTs +
//! halation + organic silver-halide grain + irregular black film-scan gate
//! borders + print/social white borders.

pub mod effects;

use crate::{analyse, fuji, lut, recipes, ui};
use effects::{apply_pipeline, StudioParams};
use image::imageops::FilterType;
use image::RgbImage;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiny_http::{Header, Method, Request, Response, Server};

static INDEX_HTML: &str = include_str!("index.html");

const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 256 * 1024;
const PROXY_MAX_EDGE: u32 = 2000;
const HIRES_MAX_EDGE: u32 = 4000;

struct StudioImage {
    name: String,
    path: PathBuf,
    is_raf: bool,
}

struct LutEntry {
    id: String,
    name: String,
    spec: String,
}

struct State {
    root: Mutex<PathBuf>,
    cache: PathBuf,
    images: Mutex<Vec<StudioImage>>,
    luts: Mutex<Vec<LutEntry>>,
    lut_cache: Mutex<HashMap<String, Arc<lut::Lut3D>>>,
    /// Cached downscaled RGB proxy per "(image_id):(base_key):(max_edge)"
    proxies: Mutex<HashMap<String, Arc<RgbImage>>>,
    /// Cached EXIF recipe guesses per image path
    guesses: Mutex<HashMap<PathBuf, Value>>,
    camera: Mutex<()>,
    busy: Mutex<Option<String>>,
}

type Resp = Response<std::io::Cursor<Vec<u8>>>;

pub fn serve(root: &Path, port: u16, open_browser: bool) {
    let root = root.canonicalize().unwrap_or_else(|e| {
        eprintln!("Error: cannot open folder '{}': {e}", root.display());
        std::process::exit(1);
    });

    let mut cache = std::env::temp_dir().join(format!("fxraw-studio-{port}"));
    let _ = std::fs::remove_dir_all(&cache);
    if cache.exists() {
        cache = std::env::temp_dir().join(format!("fxraw-studio-{port}-{}", std::process::id()));
    }
    for sub in ["uploads", "luts", "bases", "thumbs"] {
        if let Err(e) = std::fs::create_dir_all(cache.join(sub)) {
            eprintln!("Error: cannot create cache dir '{}': {e}", cache.display());
            std::process::exit(1);
        }
    }

    let addr = format!("127.0.0.1:{port}");
    let server = Server::http(&addr).unwrap_or_else(|e| {
        eprintln!("Error: cannot listen on {addr}: {e}");
        eprintln!("Try another port with --port.");
        std::process::exit(1);
    });
    let url = format!("http://{addr}/");
    println!("fxraw Film Studio running at {url}");
    println!("  folder: {}", root.display());
    println!("  cache:  {}", cache.display());
    println!("Press Ctrl+C to stop.\n");
    if open_browser {
        open_url(&url);
    }

    let initial_images = scan_folder_images(&root);
    let initial_luts = discover_luts(&root);

    let state = Arc::new(State {
        root: Mutex::new(root),
        cache,
        images: Mutex::new(initial_images),
        luts: Mutex::new(initial_luts),
        lut_cache: Mutex::new(HashMap::new()),
        proxies: Mutex::new(HashMap::new()),
        guesses: Mutex::new(HashMap::new()),
        camera: Mutex::new(()),
        busy: Mutex::new(None),
    });

    for req in server.incoming_requests() {
        let state = Arc::clone(&state);
        std::thread::spawn(move || handle(&state, req));
    }
}

fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn handle(state: &Arc<State>, mut req: Request) {
    let raw_url = req.url().to_string();
    let path_str = raw_url.split('?').next().unwrap_or(&raw_url);
    let segs: Vec<&str> = path_str
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let method = req.method().clone();

    let resp = match (&method, segs.as_slice()) {
        (Method::Get, []) => html_resp(INDEX_HTML),
        (Method::Get, ["api", "init"]) => json_resp(200, init_payload(state)),
        (Method::Get, ["api", "images", id, "thumb"]) => with_image(state, id, |i| thumb_resp(state, i)),
        (Method::Get, ["api", "images", id, "guess"]) => with_image(state, id, |i| guess_resp(state, i)),
        (Method::Get, ["api", "images", id, "base", key]) => {
            let rot = query_u16(&raw_url, "rot").unwrap_or(0);
            with_image(state, id, |i| base_preview_resp(state, i, key, rot))
        }
        (Method::Post, ["api", "upload"]) => upload_photo(state, &mut req),
        (Method::Post, ["api", "upload-lut"]) => upload_lut(state, &mut req),
        (Method::Post, ["api", "pick-folder"]) => pick_folder(state),
        (Method::Post, ["api", "open-folder"]) => open_folder_req(state, &mut req),
        (Method::Post, ["api", "develop-base"]) => develop_base(state, &mut req),
        (Method::Post, ["api", "preview"]) => render_preview(state, &mut req),
        (Method::Post, ["api", "export"]) => export_full(state, &mut req, false),
        (Method::Post, ["api", "download"]) => export_full(state, &mut req, true),
        _ => json_err(404, "not found"),
    };
    let _ = req.respond(resp);
}

fn with_image(state: &State, id_str: &str, f: impl FnOnce(usize) -> Resp) -> Resp {
    let Ok(id) = id_str.parse::<usize>() else {
        return json_err(400, "invalid image id");
    };
    if id >= state.images.lock().unwrap().len() {
        return json_err(404, "image not found");
    }
    f(id)
}

fn scan_folder_images(root: &Path) -> Vec<StudioImage> {
    let mut found: Vec<(String, PathBuf, bool)> = Vec::new();
    let dirs = [root.to_path_buf(), root.join("_RAF")];
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            let ext_l = ext.to_ascii_lowercase();
            let is_raf = ext_l == "raf";
            let is_img = matches!(ext_l.as_str(), "jpg" | "jpeg" | "png");
            if !is_raf && !is_img {
                continue;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if !found.iter().any(|(_, existing, _)| existing == &p) {
                found.push((name, p, is_raf));
            }
        }
    }
    found.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    found
        .into_iter()
        .map(|(name, path, is_raf)| StudioImage { name, path, is_raf })
        .collect()
}

fn read_cube_title(path: &Path) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(f);
    use std::io::BufRead;
    for line in reader.lines().take(12).flatten() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("TITLE").or_else(|| trimmed.strip_prefix("title")) {
            let t = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn discover_luts(root: &Path) -> Vec<LutEntry> {
    let mut luts = vec![LutEntry {
        id: lut::BUILTIN_GR2_POSITIVE.to_string(),
        name: "Ricoh GR II Positive Film (X-Trans 5 Provia)".to_string(),
        spec: lut::BUILTIN_GR2_POSITIVE.to_string(),
    }];

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut search_dirs = vec![
        manifest_dir.join("data").join("luts").join("film"),
        manifest_dir.join("gr2-positive-film").join("luts"),
        manifest_dir.join("data").join("luts"),
        root.to_path_buf(),
        root.join("luts"),
        root.join("gr2-positive-film").join("luts"),
    ];
    if let Ok(cwd) = std::env::current_dir() {
        search_dirs.push(cwd.join("data").join("luts").join("film"));
        search_dirs.push(cwd.join("gr2-positive-film").join("luts"));
        search_dirs.push(cwd.join("data").join("luts"));
    }

    let mut seen_paths: Vec<PathBuf> = Vec::new();
    for dir in search_dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("cube"))
                        .unwrap_or(false)
            })
            .collect();
        entries.sort();
        for p in entries {
            let canon = p.canonicalize().unwrap_or(p);
            if seen_paths.contains(&canon) {
                continue;
            }
            seen_paths.push(canon.clone());
            let name = read_cube_title(&canon).unwrap_or_else(|| {
                canon
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "custom".to_string())
                    .replace('-', " ")
            });
            luts.push(LutEntry {
                id: format!("file:{}", luts.len()),
                name,
                spec: canon.to_string_lossy().to_string(),
            });
        }
    }
    luts
}

fn init_payload(state: &State) -> Value {
    let imgs: Vec<Value> = state
        .images
        .lock()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(id, im)| {
            json!({
                "id": id,
                "name": im.name,
                "is_raf": im.is_raf,
            })
        })
        .collect();

    let luts: Vec<Value> = state
        .luts
        .lock()
        .unwrap()
        .iter()
        .map(|l| json!({ "id": l.id, "name": l.name }))
        .collect();

    let recs: Vec<Value> = recipes::all()
        .iter()
        .map(|r| {
            json!({
                "slug": r.slug,
                "name": r.name,
                "film_sim": r.film_sim,
                "has_lut": r.lut.is_some(),
            })
        })
        .collect();

    let presets = vec![
        json!({
            "id": "gr2-scan",
            "name": "GR II Positive 35mm",
            "desc": "LUT GR II Positive Film + filo nero da scansione + cornice bianca",
            "params": StudioParams {
                lut_id: Some(lut::BUILTIN_GR2_POSITIVE.to_string()),
                lut_strength: 100.0,
                grain_amount: 16.0,
                grain_size: 1.15,
                grain_chroma: 15.0,
                gate_enabled: true,
                gate_style: "lab".to_string(),
                gate_thickness: 0.45,
                gate_roughness: 65.0,
                gate_flecks: 35.0,
                gate_softness: 10.0,
                border_enabled: true,
                border_thickness: 2.0,
                border_aspect: "original".to_string(),
                border_color: "white".to_string(),
                ..Default::default()
            }
        }),
        json!({
            "id": "frontier-35mm",
            "name": "35mm Lab Scan (4:5)",
            "desc": "Filo nero asimmetrico da scanner + cornice bianca 4:5 pulita",
            "params": StudioParams {
                grain_amount: 20.0,
                grain_size: 1.2,
                grain_chroma: 20.0,
                gate_enabled: true,
                gate_style: "lab".to_string(),
                gate_thickness: 0.45,
                gate_roughness: 75.0,
                gate_flecks: 40.0,
                gate_softness: 10.0,
                border_enabled: true,
                border_thickness: 1.5,
                border_aspect: "4:5".to_string(),
                border_color: "white".to_string(),
                ..Default::default()
            }
        }),
        json!({
            "id": "partial-sliver",
            "name": "Bordo Parziale 35mm",
            "desc": "Sottile bordino nero solo su alcuni lati/angoli + bordo bianco fine",
            "params": StudioParams {
                grain_amount: 16.0,
                grain_size: 1.15,
                grain_chroma: 15.0,
                gate_enabled: true,
                gate_style: "partial".to_string(),
                gate_thickness: 0.40,
                gate_roughness: 85.0,
                gate_flecks: 45.0,
                gate_softness: 8.0,
                border_enabled: true,
                border_thickness: 1.5,
                border_aspect: "original".to_string(),
                border_color: "white".to_string(),
                ..Default::default()
            }
        }),
        json!({
            "id": "cinestill-night",
            "name": "Tungsten Halation",
            "desc": "Halation caldo sulle alte luci, grana marcata, cornice nera 35mm",
            "params": StudioParams {
                contrast: 8.0,
                fade: 10.0,
                warmth: -8.0,
                halation: 65.0,
                vignette: 22.0,
                grain_amount: 38.0,
                grain_size: 1.5,
                grain_chroma: 30.0,
                gate_enabled: true,
                gate_style: "full".to_string(),
                gate_thickness: 0.55,
                gate_roughness: 45.0,
                gate_flecks: 30.0,
                gate_softness: 15.0,
                border_enabled: false,
                ..Default::default()
            }
        }),
        json!({
            "id": "polaroid",
            "name": "Instant Polaroid",
            "desc": "Cornice Polaroid con margine inferiore ampio, fade caldo",
            "params": StudioParams {
                fade: 20.0,
                warmth: 8.0,
                saturation: -6.0,
                vignette: 18.0,
                grain_amount: 24.0,
                grain_size: 1.35,
                grain_chroma: 20.0,
                gate_enabled: false,
                border_enabled: true,
                border_thickness: 7.0,
                border_aspect: "polaroid".to_string(),
                border_color: "cream".to_string(),
                ..Default::default()
            }
        }),
        json!({
            "id": "clean",
            "name": "Reset / Pulito",
            "desc": "Nessun effetto applicato",
            "params": StudioParams::default()
        }),
    ];

    json!({
        "folder": state.root.lock().unwrap().display().to_string(),
        "camera_connected": fuji::try_open_camera().is_ok(),
        "busy": state.busy.lock().unwrap().clone(),
        "images": imgs,
        "luts": luts,
        "recipes": recs,
        "presets": presets,
    })
}

fn header_value(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_string())
}

fn sanitize_filename(raw: &str, fallback: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| fallback.to_string());
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn switch_folder(state: &State, new_dir: &Path) -> Result<Value, String> {
    let canon = new_dir
        .canonicalize()
        .map_err(|e| format!("cannot open folder '{}': {e}", new_dir.display()))?;
    if !canon.is_dir() {
        return Err(format!("'{}' is not a folder", canon.display()));
    }

    // Clear per-folder cached thumbnails, bases, and RAM proxies
    for sub in ["thumbs", "bases"] {
        let d = state.cache.join(sub);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::create_dir_all(&d);
    }
    state.proxies.lock().unwrap().clear();

    let new_images = scan_folder_images(&canon);
    let new_luts = discover_luts(&canon);

    *state.root.lock().unwrap() = canon;
    *state.images.lock().unwrap() = new_images;
    *state.luts.lock().unwrap() = new_luts;

    Ok(init_payload(state))
}

#[derive(Deserialize)]
struct OpenFolderReq {
    path: String,
}

fn open_folder_req(state: &State, req: &mut Request) -> Resp {
    let body: OpenFolderReq = match read_json(req) {
        Ok(v) => v,
        Err(e) => return json_err(400, &e),
    };
    match switch_folder(state, Path::new(body.path.trim())) {
        Ok(payload) => json_resp(200, payload),
        Err(e) => json_err(400, &e),
    }
}

fn pick_folder(state: &State) -> Resp {
    #[cfg(target_os = "macos")]
    {
        let cur = state.root.lock().unwrap().display().to_string();
        let escaped = cur.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "POSIX path of (choose folder with prompt \"Scegli una cartella di foto\" default location (POSIX file \"{escaped}\"))"
        );
        let out = std::process::Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let chosen = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if chosen.is_empty() {
                    return json_resp(200, json!({ "cancelled": true }));
                }
                match switch_folder(state, Path::new(&chosen)) {
                    Ok(payload) => json_resp(200, payload),
                    Err(e) => json_err(400, &e),
                }
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                if err.contains("-128") || err.to_lowercase().contains("cancel") {
                    json_resp(200, json!({ "cancelled": true }))
                } else {
                    json_err(500, &format!("Finder picker error: {}", err.trim()))
                }
            }
            Err(e) => json_err(500, &format!("osascript failed: {e}")),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = state;
        json_err(501, "native folder picker is only supported on macOS")
    }
}

fn upload_photo(state: &State, req: &mut Request) -> Resp {
    let raw_name = header_value(req, "X-Filename").unwrap_or_else(|| "upload.jpg".to_string());
    let name = sanitize_filename(&raw_name, "upload.jpg");
    let ext = Path::new(&name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let is_raf = ext == "raf";
    if !is_raf && !matches!(ext.as_str(), "jpg" | "jpeg" | "png") {
        return json_err(400, "unsupported file type (use .RAF, .JPG, .PNG)");
    }

    let mut data = Vec::new();
    if let Err(e) = req.as_reader().take(MAX_UPLOAD_BYTES + 1).read_to_end(&mut data) {
        return json_err(400, &format!("read error: {e}"));
    }
    if data.len() as u64 > MAX_UPLOAD_BYTES {
        return json_err(413, "file too large");
    }

    let id = {
        let imgs = state.images.lock().unwrap();
        imgs.len()
    };
    let dest = state.cache.join("uploads").join(format!("{id}-{name}"));
    if let Err(e) = std::fs::write(&dest, &data) {
        return json_err(500, &format!("write failed: {e}"));
    }
    let mut imgs = state.images.lock().unwrap();
    let new_id = imgs.len();
    imgs.push(StudioImage {
        name: name.clone(),
        path: dest,
        is_raf,
    });
    json_resp(
        200,
        json!({ "id": new_id, "name": name, "is_raf": is_raf }),
    )
}

fn upload_lut(state: &State, req: &mut Request) -> Resp {
    let raw_name = header_value(req, "X-Filename").unwrap_or_else(|| "custom.cube".to_string());
    let name = sanitize_filename(&raw_name, "custom.cube");
    if !name.to_ascii_lowercase().ends_with(".cube") {
        return json_err(400, "only .cube 3D LUT files are supported");
    }
    let mut data = Vec::new();
    if let Err(e) = req.as_reader().take(32 * 1024 * 1024).read_to_end(&mut data) {
        return json_err(400, &format!("read error: {e}"));
    }
    let text = match String::from_utf8(data) {
        Ok(s) => s,
        Err(_) => return json_err(400, "LUT file must be valid UTF-8 text"),
    };
    let parsed = match lut::Lut3D::parse(&text) {
        Ok(l) => l,
        Err(e) => return json_err(400, &format!("invalid .cube LUT: {e}")),
    };

    let mut luts = state.luts.lock().unwrap();
    let id = format!("upload:{}", luts.len());
    let dest = state.cache.join("luts").join(format!("{}-{name}", luts.len()));
    let _ = std::fs::write(&dest, text.as_bytes());
    let display = Path::new(&name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.clone())
        .replace('-', " ");
    luts.push(LutEntry {
        id: id.clone(),
        name: display.clone(),
        spec: dest.to_string_lossy().to_string(),
    });
    state
        .lut_cache
        .lock()
        .unwrap()
        .insert(id.clone(), Arc::new(parsed));

    json_resp(200, json!({ "id": id, "name": display }))
}

fn base_cache_path(state: &State, id: usize, base_key: &str) -> PathBuf {
    let safe_key: String = base_key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    state.cache.join("bases").join(format!("{id}__{safe_key}.jpg"))
}

/// Ensure full-res base JPEG bytes exist on disk for `(id, "as-shot")` or a previously
/// camera-developed `(id, "recipe:<slug>")`.
fn load_base_bytes(state: &State, id: usize, base_key: &str) -> Result<Vec<u8>, String> {
    let cached = base_cache_path(state, id, base_key);
    if cached.exists() {
        return std::fs::read(&cached).map_err(|e| format!("cache read failed: {e}"));
    }

    if base_key != "as-shot" {
        return Err(format!("base '{base_key}' not developed yet"));
    }

    let (path, is_raf) = {
        let imgs = state.images.lock().unwrap();
        let im = imgs.get(id).ok_or("image not found")?;
        (im.path.clone(), im.is_raf)
    };

    let bytes = if is_raf {
        let raf = std::fs::read(&path).map_err(|e| format!("cannot read RAF: {e}"))?;
        fuji::embedded_jpeg(&raf)
            .map(|b| b.to_vec())
            .ok_or_else(|| "no embedded JPEG preview in this RAF".to_string())?
    } else {
        let raw = std::fs::read(&path).map_err(|e| format!("cannot read image: {e}"))?;
        // If already JPEG, keep bytes intact (preserves EXIF); if PNG, re-encode to JPEG.
        if raw.starts_with(&[0xFF, 0xD8]) {
            raw
        } else {
            let img = image::load_from_memory(&raw)
                .map_err(|e| format!("cannot decode image: {e}"))?
                .to_rgb8();
            encode_jpeg(&img, 96)?
        }
    };

    let _ = std::fs::write(&cached, &bytes);
    Ok(bytes)
}

fn load_proxy_rgb(state: &State, id: usize, base_key: &str, max_edge: u32) -> Result<Arc<RgbImage>, String> {
    let map_key = format!("{id}:{base_key}:{max_edge}");
    if let Some(existing) = state.proxies.lock().unwrap().get(&map_key) {
        return Ok(Arc::clone(existing));
    }

    let bytes = load_base_bytes(state, id, base_key)?;
    let orient = jpeg_exif_orientation(&bytes);
    let decoded = image::load_from_memory(&bytes)
        .map_err(|e| format!("cannot decode base image: {e}"))?;
    let (w, h) = (decoded.width(), decoded.height());
    let rgb = if w.max(h) > max_edge {
        let resized = decoded.resize(max_edge, max_edge, FilterType::Lanczos3);
        resized.to_rgb8()
    } else {
        decoded.to_rgb8()
    };
    let rgb = apply_exif_orientation(rgb, orient);

    let arc = Arc::new(rgb);
    state.proxies.lock().unwrap().insert(map_key, Arc::clone(&arc));
    Ok(arc)
}

fn guess_resp(state: &State, id: usize) -> Resp {
    let path = {
        let imgs = state.images.lock().unwrap();
        let Some(im) = imgs.get(id) else {
            return json_err(404, "image not found");
        };
        im.path.clone()
    };
    if let Some(cached) = state.guesses.lock().unwrap().get(&path) {
        return json_resp(200, cached.clone());
    }
    match analyse::analyse_file(&path, 3) {
        Ok(a) => {
            let film_sim = a
                .settings
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("Film Simulation"))
                .map(|(_, v)| v.clone());
            let val = json!({
                "film_sim": film_sim,
                "matches": a.matches.iter().map(|m| json!({
                    "slug": m.recipe.slug,
                    "name": m.recipe.name,
                    "percent": (m.percent * 10.0).round() / 10.0,
                })).collect::<Vec<_>>(),
            });
            state.guesses.lock().unwrap().insert(path, val.clone());
            json_resp(200, val)
        }
        Err(e) => json_resp(200, json!({ "matches": [], "error": e })),
    }
}

fn thumb_resp(state: &State, id: usize) -> Resp {
    let thumb_path = state.cache.join("thumbs").join(format!("{id}.jpg"));
    if let Ok(bytes) = std::fs::read(&thumb_path) {
        return jpeg_resp(bytes, None);
    }
    let bytes = match load_base_bytes(state, id, "as-shot") {
        Ok(b) => b,
        Err(e) => return json_err(422, &e),
    };
    let orient = jpeg_exif_orientation(&bytes);
    let decoded = match image::load_from_memory(&bytes) {
        Ok(i) => i,
        Err(e) => return json_err(500, &format!("decode error: {e}")),
    };
    let small = apply_exif_orientation(
        decoded.resize(260, 260, FilterType::Triangle).to_rgb8(),
        orient,
    );
    let encoded = match encode_jpeg(&small, 82) {
        Ok(b) => b,
        Err(e) => return json_err(500, &e),
    };
    let _ = std::fs::write(&thumb_path, &encoded);
    jpeg_resp(encoded, None)
}

fn query_u16(raw_url: &str, key: &str) -> Option<u16> {
    let q = raw_url.split('?').nth(1)?;
    for pair in q.split('&') {
        let mut it = pair.splitn(2, '=');
        if it.next() == Some(key) {
            return it.next()?.parse().ok();
        }
    }
    None
}

fn base_preview_resp(state: &State, id: usize, key: &str, rot: u16) -> Resp {
    let rgb = match load_proxy_rgb(state, id, key, HIRES_MAX_EDGE) {
        Ok(r) => r,
        Err(e) => return json_err(404, &e),
    };
    let rotated;
    let out: &RgbImage = match rot % 360 {
        90 => {
            rotated = image::imageops::rotate90(rgb.as_ref());
            &rotated
        }
        180 => {
            rotated = image::imageops::rotate180(rgb.as_ref());
            &rotated
        }
        270 => {
            rotated = image::imageops::rotate270(rgb.as_ref());
            &rotated
        }
        _ => rgb.as_ref(),
    };
    match encode_jpeg(out, 92) {
        Ok(b) => jpeg_resp(b, None),
        Err(e) => json_err(500, &e),
    }
}

#[derive(Deserialize)]
struct DevelopBaseReq {
    image_id: usize,
    recipe_slug: String,
}

fn develop_base(state: &State, req: &mut Request) -> Resp {
    let body: DevelopBaseReq = match read_json(req) {
        Ok(v) => v,
        Err(e) => return json_err(400, &e),
    };
    let (name, path, is_raf) = {
        let imgs = state.images.lock().unwrap();
        let Some(im) = imgs.get(body.image_id) else {
            return json_err(404, "image not found");
        };
        (im.name.clone(), im.path.clone(), im.is_raf)
    };
    if !is_raf {
        return json_err(400, "only .RAF files can be developed on the Fuji camera");
    }
    let Some(recipe) = recipes::find(&body.recipe_slug) else {
        return json_err(404, &format!("recipe '{}' not found", body.recipe_slug));
    };

    let base_key = format!("recipe-{}", recipe.slug);
    let cached = base_cache_path(state, body.image_id, &base_key);
    if cached.exists() {
        return json_resp(
            200,
            json!({ "base_key": base_key, "label": recipe.name, "cached": true }),
        );
    }

    let settings = recipe.to_settings();

    let _guard = state.camera.lock().unwrap();
    *state.busy.lock().unwrap() = Some(format!("Developing {name} with {}...", recipe.name));
    println!("studio: developing {name} -> {} ...", recipe.name);

    let res = fuji::try_open_camera().and_then(|mut cam| {
        fuji::convert_raf_to_jpeg(
            &mut *cam,
            &path.to_string_lossy(),
            &settings,
            &ui::ConvertProgress::quiet(),
        )
    });
    *state.busy.lock().unwrap() = None;

    let (jpeg_bytes, _warnings) = match res {
        Ok(b) => b,
        Err(e) => return json_err(503, &format!("camera error: {e}")),
    };

    if let Err(e) = std::fs::write(&cached, &jpeg_bytes) {
        return json_err(500, &format!("failed to cache camera JPEG: {e}"));
    }
    // Clear any stale proxies for this key
    state
        .proxies
        .lock()
        .unwrap()
        .retain(|k, _| !k.starts_with(&format!("{}:{base_key}:", body.image_id)));

    json_resp(
        200,
        json!({ "base_key": base_key, "label": recipe.name, "cached": false }),
    )
}

fn resolve_lut(state: &State, lut_id: Option<&str>) -> Result<Option<Arc<lut::Lut3D>>, String> {
    let Some(id) = lut_id else {
        return Ok(None);
    };
    if id.is_empty() || id == "none" {
        return Ok(None);
    }
    if let Some(cached) = state.lut_cache.lock().unwrap().get(id) {
        return Ok(Some(Arc::clone(cached)));
    }
    let spec = {
        let luts = state.luts.lock().unwrap();
        luts.iter()
            .find(|l| l.id == id)
            .map(|l| l.spec.clone())
            .ok_or_else(|| format!("LUT '{id}' not found"))?
    };
    let parsed = Arc::new(lut::load_lut(&spec)?);
    state
        .lut_cache
        .lock()
        .unwrap()
        .insert(id.to_string(), Arc::clone(&parsed));
    Ok(Some(parsed))
}

#[derive(Deserialize)]
struct RenderReq {
    image_id: usize,
    #[serde(default = "default_base_key")]
    base_key: String,
    #[serde(default)]
    params: StudioParams,
    #[serde(default)]
    hi_res: bool,
}

fn default_base_key() -> String {
    "as-shot".to_string()
}

fn render_preview(state: &State, req: &mut Request) -> Resp {
    let t0 = Instant::now();
    let body: RenderReq = match read_json(req) {
        Ok(v) => v,
        Err(e) => return json_err(400, &e),
    };
    let (max_edge, quality) = if body.hi_res {
        (HIRES_MAX_EDGE, 94)
    } else {
        (PROXY_MAX_EDGE, 90)
    };
    let proxy = match load_proxy_rgb(state, body.image_id, &body.base_key, max_edge) {
        Ok(p) => p,
        Err(e) => return json_err(404, &e),
    };
    let loaded_lut = match resolve_lut(state, body.params.lut_id.as_deref()) {
        Ok(l) => l,
        Err(e) => return json_err(400, &e),
    };

    let out_rgb = apply_pipeline(&proxy, &body.params, loaded_lut.as_deref());
    let encoded = match encode_jpeg(&out_rgb, quality) {
        Ok(b) => b,
        Err(e) => return json_err(500, &e),
    };
    let ms = t0.elapsed().as_millis();
    let mut resp = jpeg_resp(encoded, None);
    if let Ok(h) = Header::from_bytes("X-Render-Ms", ms.to_string()) {
        resp.add_header(h);
    }
    resp
}

fn export_full(state: &State, req: &mut Request, download: bool) -> Resp {
    let body: RenderReq = match read_json(req) {
        Ok(v) => v,
        Err(e) => return json_err(400, &e),
    };
    let orig_name = {
        let imgs = state.images.lock().unwrap();
        let Some(im) = imgs.get(body.image_id) else {
            return json_err(404, "image not found");
        };
        im.name.clone()
    };

    let base_bytes = match load_base_bytes(state, body.image_id, &body.base_key) {
        Ok(b) => b,
        Err(e) => return json_err(404, &e),
    };
    let orient = jpeg_exif_orientation(&base_bytes);
    let full_rgb = match image::load_from_memory(&base_bytes) {
        Ok(i) => apply_exif_orientation(i.to_rgb8(), orient),
        Err(e) => return json_err(500, &format!("decode error: {e}")),
    };
    let loaded_lut = match resolve_lut(state, body.params.lut_id.as_deref()) {
        Ok(l) => l,
        Err(e) => return json_err(400, &e),
    };

    let out_rgb = apply_pipeline(&full_rgb, &body.params, loaded_lut.as_deref());
    let encoded = match encode_jpeg(&out_rgb, 95) {
        Ok(b) => b,
        Err(e) => return json_err(500, &e),
    };
    let mut final_bytes = lut::preserve_jpeg_metadata(&base_bytes, &encoded);
    reset_exif_orientation_in_place(&mut final_bytes);

    let stem = Path::new(&orig_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "photo".to_string());
    let filename = format!("{stem}-studio.jpg");

    if download {
        return jpeg_resp(final_bytes, Some(&filename));
    }

    let out_dir = state.root.lock().unwrap().join("studio_exports");
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return json_err(500, &format!("cannot create studio_exports dir: {e}"));
    }
    let mut dest = out_dir.join(&filename);
    let mut n = 2usize;
    while dest.exists() {
        dest = out_dir.join(format!("{stem}-studio-{n}.jpg"));
        n += 1;
    }
    if let Err(e) = std::fs::write(&dest, &final_bytes) {
        return json_err(500, &format!("write failed: {e}"));
    }
    fuji::chown_to_sudo_user(&dest.to_string_lossy());

    json_resp(
        200,
        json!({
            "path": dest.display().to_string(),
            "width": out_rgb.width(),
            "height": out_rgb.height(),
            "bytes": final_bytes.len(),
        }),
    )
}

fn encode_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(img)
        .map_err(|e| format!("JPEG encode error: {e}"))?;
    Ok(out)
}

fn read_json<T: serde::de::DeserializeOwned>(req: &mut Request) -> Result<T, String> {
    let mut buf = Vec::new();
    req.as_reader()
        .take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read error: {e}"))?;
    if buf.len() as u64 > MAX_JSON_BYTES {
        return Err("JSON body too large".to_string());
    }
    serde_json::from_slice(&buf).map_err(|e| format!("invalid JSON: {e}"))
}

fn html_resp(html: &str) -> Resp {
    Response::from_data(html.as_bytes().to_vec()).with_header(
        Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap(),
    )
}

fn json_resp(code: u16, val: Value) -> Resp {
    Response::from_data(val.to_string().into_bytes())
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
}

fn json_err(code: u16, msg: &str) -> Resp {
    json_resp(code, json!({ "error": msg }))
}

fn jpeg_resp(bytes: Vec<u8>, download_name: Option<&str>) -> Resp {
    let mut resp = Response::from_data(bytes)
        .with_header(Header::from_bytes("Content-Type", "image/jpeg").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    if let Some(name) = download_name {
        if let Ok(h) = Header::from_bytes(
            "Content-Disposition",
            format!("attachment; filename=\"{name}\""),
        ) {
            resp.add_header(h);
        }
    }
    resp
}

/// Locate the EXIF Orientation (tag 0x0112) value field in a JPEG's APP1 segment.
/// Returns `(byte_offset_of_u16_value, little_endian)`.
fn find_exif_orientation_offset(jpeg: &[u8]) -> Option<(usize, bool)> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < jpeg.len() {
        if jpeg[i] != 0xFF {
            break;
        }
        while i < jpeg.len() && jpeg[i] == 0xFF {
            i += 1;
        }
        if i >= jpeg.len() {
            break;
        }
        let marker = jpeg[i];
        i += 1;
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        if i + 2 > jpeg.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([jpeg[i], jpeg[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > jpeg.len() {
            break;
        }
        if marker == 0xE1 && seg_len >= 16 && &jpeg[i + 2..i + 8] == b"Exif\0\0" {
            let tiff = i + 8;
            let seg_end = i + seg_len;
            if tiff + 8 > seg_end {
                i += seg_len;
                continue;
            }
            let le = match &jpeg[tiff..tiff + 2] {
                b"II" => true,
                b"MM" => false,
                _ => {
                    i += seg_len;
                    continue;
                }
            };
            let rd16 = |off: usize| -> u16 {
                if le {
                    u16::from_le_bytes([jpeg[off], jpeg[off + 1]])
                } else {
                    u16::from_be_bytes([jpeg[off], jpeg[off + 1]])
                }
            };
            let rd32 = |off: usize| -> u32 {
                if le {
                    u32::from_le_bytes([jpeg[off], jpeg[off + 1], jpeg[off + 2], jpeg[off + 3]])
                } else {
                    u32::from_be_bytes([jpeg[off], jpeg[off + 1], jpeg[off + 2], jpeg[off + 3]])
                }
            };
            let ifd0_rel = rd32(tiff + 4) as usize;
            let ifd0 = tiff.checked_add(ifd0_rel)?;
            if ifd0 + 2 > seg_end {
                i += seg_len;
                continue;
            }
            let count = rd16(ifd0) as usize;
            let mut ent = ifd0 + 2;
            for _ in 0..count {
                if ent + 12 > seg_end {
                    break;
                }
                let tag = rd16(ent);
                if tag == 0x0112 {
                    return Some((ent + 8, le));
                }
                ent += 12;
            }
        }
        i += seg_len;
    }
    None
}

fn jpeg_exif_orientation(jpeg: &[u8]) -> u16 {
    let Some((off, le)) = find_exif_orientation_offset(jpeg) else {
        return 1;
    };
    if off + 2 > jpeg.len() {
        return 1;
    }
    if le {
        u16::from_le_bytes([jpeg[off], jpeg[off + 1]])
    } else {
        u16::from_be_bytes([jpeg[off], jpeg[off + 1]])
    }
}

/// After physically applying EXIF orientation to pixels, reset the preserved
/// EXIF Orientation tag to 1 (normal) so viewers don't rotate the image twice.
fn reset_exif_orientation_in_place(jpeg: &mut [u8]) {
    if let Some((off, le)) = find_exif_orientation_offset(jpeg) {
        if off + 2 <= jpeg.len() {
            let bytes = if le { 1u16.to_le_bytes() } else { 1u16.to_be_bytes() };
            jpeg[off] = bytes[0];
            jpeg[off + 1] = bytes[1];
        }
    }
}

fn apply_exif_orientation(img: RgbImage, orient: u16) -> RgbImage {
    match orient {
        2 => image::imageops::flip_horizontal(&img),
        3 => image::imageops::rotate180(&img),
        4 => image::imageops::flip_vertical(&img),
        5 => image::imageops::flip_horizontal(&image::imageops::rotate90(&img)),
        6 => image::imageops::rotate90(&img),
        7 => image::imageops::flip_horizontal(&image::imageops::rotate270(&img)),
        8 => image::imageops::rotate270(&img),
        _ => img,
    }
}
