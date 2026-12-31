#![allow(
    clippy::cast_possible_truncation,
    clippy::doc_markdown,
    clippy::struct_field_names,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::missing_errors_doc
)]

//! `nexac build apk`: package a NEXA program as a signed debug APK.
//!
//! The APK contains a generated Kotlin WebView shell (no INTERNET
//! permission; everything is served from APK assets under
//! `https://nexa.local/`), the program's `.nx` sources and its
//! compiled `.nxbc` bytecode under `assets/app/`, and a web UI under
//! `assets/www/` — either a directory given with `--assets` (for
//! example a Studio export or a `std::gui` page) or a generated page
//! showing the bundled source.
//!
//! Honest limit: the shell does not execute the NEXA VM on-device
//! yet, so the bundled bytecode is packaged, not run. A program
//! whose UI is a web page (Studio, `std::gui`/`std::web` front end)
//! works through `--assets`; a console program shows its source.
//!
//! Building needs the Android SDK build-tools (`aapt2`, `d8`,
//! `zipalign`, `apksigner`), a platform `android.jar`, a JDK
//! (`java`/`javac`/`keytool`) and a Kotlin compiler
//! (`kotlin-compiler-embeddable` + `kotlin-stdlib` jars, e.g. from a
//! Gradle distribution or a Kotlin install). Discovery order and
//! overrides: `--sdk`, `$ANDROID_HOME`, `$ANDROID_SDK_ROOT`,
//! `~/workspace/tools/android-sdk`, `~/Android/Sdk`,
//! `/opt/android-sdk`; `$JAVA_HOME`, `~/workspace/tools/jdk17`,
//! `~/workspace/tools/jdk`, `/usr/lib/jvm/*`, `javac` on `PATH`;
//! `$NEXA_KOTLIN_LIB`, `kotlinc` on `PATH`,
//! `~/workspace/tools/gradle-*/lib`, `/usr/share/kotlin/lib`,
//! `/opt/kotlin/lib`. When anything is missing the error lists every
//! missing piece and how to point `nexac` at it — nothing is
//! downloaded and no Gradle daemon is involved.
//!
//! Signing uses the standard Android debug key
//! (`~/.android/debug.keystore`, created with `keytool` when absent,
//! alias `androiddebugkey`). Debug-signed APKs install on a device
//! for testing; they are not Play Store release builds.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Inputs for one APK build, assembled by `commands::cmd_build`.
pub struct ApkOptions {
    /// Launcher label / app name.
    pub label: String,
    /// Android application id, e.g. `iq.nexa.demo`.
    pub package: String,
    /// `versionName` (from `nexa.toml` when available).
    pub version_name: String,
    /// `versionCode`.
    pub version_code: u32,
    /// Entry source file; bundled as `assets/app/main.nx`.
    pub entry: PathBuf,
    /// Extra files bundled under `assets/app/` as `(relative, path)`.
    pub extra_files: Vec<(String, PathBuf)>,
    /// Compiled `.nxbc` bytecode; bundled as `assets/app/app.nxbc`.
    pub bytecode: Vec<u8>,
    /// Web UI directory bundled as `assets/www/` (must contain
    /// `index.html`); `None` generates a source-view page.
    pub assets_dir: Option<PathBuf>,
    /// Explicit Android SDK root (`--sdk`).
    pub sdk: Option<PathBuf>,
    /// Final `.apk` path.
    pub output: PathBuf,
}

struct Tools {
    build_tools: PathBuf,
    android_jar: PathBuf,
    java_home: PathBuf,
    kotlin_lib: PathBuf,
    kotlin_stdlib: PathBuf,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn version_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// Highest-versioned subdirectory of `dir` containing `marker`.
fn newest_subdir_with(dir: &Path, marker: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join(marker).is_file())
        .collect();
    candidates
        .sort_by_key(|path| version_key(&path.file_name().unwrap_or_default().to_string_lossy()));
    candidates.pop()
}

fn find_sdk(explicit: Option<&Path>) -> Result<(PathBuf, PathBuf), String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(path) = explicit {
        // An explicit --sdk is authoritative: never silently fall
        // back to a different SDK than the one asked for.
        roots.push(path.to_path_buf());
        return find_sdk_in(&roots);
    }
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(value) = std::env::var_os(var) {
            roots.push(PathBuf::from(value));
        }
    }
    if let Some(home) = home() {
        roots.push(home.join("workspace/tools/android-sdk"));
        roots.push(home.join("Android/Sdk"));
        roots.push(home.join("Library/Android/sdk"));
    }
    roots.push(PathBuf::from("/opt/android-sdk"));
    roots.push(PathBuf::from("/usr/lib/android-sdk"));
    find_sdk_in(&roots)
}

fn find_sdk_in(roots: &[PathBuf]) -> Result<(PathBuf, PathBuf), String> {
    for root in roots {
        let Some(build_tools) = newest_subdir_with(&root.join("build-tools"), "aapt2") else {
            continue;
        };
        if !["d8", "zipalign", "apksigner"]
            .iter()
            .all(|tool| build_tools.join(tool).is_file())
        {
            continue;
        }
        // Prefer the newest platform at or below the target SDK (35);
        // fall back to the oldest newer one.
        let platforms = root.join("platforms");
        let mut jars: Vec<(u64, PathBuf)> = std::fs::read_dir(&platforms)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.join("android.jar").is_file())
                    .map(|path| {
                        let api =
                            version_key(&path.file_name().unwrap_or_default().to_string_lossy())
                                .first()
                                .copied()
                                .unwrap_or(0);
                        (api, path.join("android.jar"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        jars.sort();
        let jar = jars
            .iter()
            .rev()
            .find(|(api, _)| *api <= 35)
            .or_else(|| jars.first())
            .map(|(_, jar)| jar.clone());
        if let Some(jar) = jar {
            return Ok((build_tools, jar));
        }
    }
    Err(format!(
        "Android SDK not found (looked in: {}). Install the SDK \
         build-tools + a platform, or pass --sdk <path> / set ANDROID_HOME",
        roots
            .iter()
            .map(|root| root.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

fn is_java_home(path: &Path) -> bool {
    ["java", "javac", "keytool"]
        .iter()
        .all(|tool| path.join("bin").join(tool).is_file())
}

fn find_java_home() -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(value) = std::env::var_os("JAVA_HOME") {
        candidates.push(PathBuf::from(value));
    }
    if let Some(home) = home() {
        candidates.push(home.join("workspace/tools/jdk17"));
        candidates.push(home.join("workspace/tools/jdk"));
    }
    if let Ok(entries) = std::fs::read_dir("/usr/lib/jvm") {
        let mut jvms: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        jvms.sort_by_key(|path| {
            version_key(&path.file_name().unwrap_or_default().to_string_lossy())
        });
        candidates.extend(jvms.into_iter().rev());
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join("javac").is_file() {
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.to_path_buf());
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|path| is_java_home(path))
        .ok_or_else(|| {
            "JDK not found (need java, javac and keytool). Install a JDK 17+ \
             or set JAVA_HOME"
                .to_owned()
        })
}

fn kotlin_stdlib_in(lib: &Path) -> Option<PathBuf> {
    let mut jars: Vec<PathBuf> = std::fs::read_dir(lib)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // kotlin-stdlib-2.3.0.jar, not kotlin-stdlib-jdk7-*.jar.
            name.strip_prefix("kotlin-stdlib-").is_some_and(|rest| {
                rest.strip_suffix(".jar")
                    .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
            })
        })
        .collect();
    jars.sort_by_key(|path| version_key(&path.file_name().unwrap_or_default().to_string_lossy()));
    jars.pop()
}

fn is_kotlin_lib(lib: &Path) -> bool {
    let has_compiler = std::fs::read_dir(lib).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("kotlin-compiler-embeddable") && name.ends_with(".jar")
                || name == "kotlin-compiler.jar"
        })
    });
    has_compiler && kotlin_stdlib_in(lib).is_some()
}

fn find_kotlin_lib() -> Result<(PathBuf, PathBuf), String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(value) = std::env::var_os("NEXA_KOTLIN_LIB") {
        candidates.push(PathBuf::from(value));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join("kotlinc").is_file() {
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join("lib"));
                }
            }
        }
    }
    if let Some(home) = home() {
        let tools = home.join("workspace/tools");
        if let Ok(entries) = std::fs::read_dir(&tools) {
            let mut gradles: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with("gradle-"))
                })
                .collect();
            gradles.sort_by_key(|path| {
                version_key(&path.file_name().unwrap_or_default().to_string_lossy())
            });
            candidates.extend(gradles.into_iter().rev().map(|dir| dir.join("lib")));
        }
    }
    candidates.push(PathBuf::from("/usr/share/kotlin/lib"));
    candidates.push(PathBuf::from("/opt/kotlin/lib"));
    for lib in &candidates {
        if is_kotlin_lib(lib) {
            let stdlib = kotlin_stdlib_in(lib).expect("checked by is_kotlin_lib");
            return Ok((lib.clone(), stdlib));
        }
    }
    Err(
        "Kotlin compiler not found (need kotlin-compiler-embeddable + \
         kotlin-stdlib jars). Install Kotlin or Gradle, or set \
         NEXA_KOTLIN_LIB to the directory containing those jars"
            .to_owned(),
    )
}

fn discover_tools(sdk: Option<&Path>) -> Result<Tools, String> {
    let mut missing: Vec<String> = Vec::new();
    let sdk_found = find_sdk(sdk).map_err(|message| missing.push(message)).ok();
    let java_home = find_java_home()
        .map_err(|message| missing.push(message))
        .ok();
    let kotlin = find_kotlin_lib()
        .map_err(|message| missing.push(message))
        .ok();
    match (sdk_found, java_home, kotlin) {
        (Some((build_tools, android_jar)), Some(java_home), Some((kotlin_lib, kotlin_stdlib))) => {
            Ok(Tools {
                build_tools,
                android_jar,
                java_home,
                kotlin_lib,
                kotlin_stdlib,
            })
        }
        _ => Err(format!(
            "cannot build APK, missing toolchain pieces:\n  - {}",
            missing.join("\n  - ")
        )),
    }
}

/// A valid Android application id: dot-separated segments, each
/// starting with a letter, then letters/digits/underscores.
#[must_use]
pub fn valid_package_id(package: &str) -> bool {
    let segments: Vec<&str> = package.split('.').collect();
    segments.len() >= 2
        && segments.iter().all(|segment| {
            let mut chars = segment.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Default application id for an app name: `iq.nexa.<sanitized>`.
#[must_use]
pub fn default_package_id(name: &str) -> String {
    let mut segment: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if segment.is_empty()
        || !segment
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    {
        segment = format!("app{segment}");
    }
    format!("iq.nexa.{segment}")
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn manifest_xml(options: &ApkOptions) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <manifest xmlns:android=\"http://schemas.android.com/apk/res/android\" \
         package=\"{package}\">\n    \
         <!-- No INTERNET permission: the shell serves bundled assets only. -->\n    \
         <application android:label=\"{label}\" android:icon=\"@mipmap/ic_launcher\" \
         android:theme=\"@android:style/Theme.Material.NoActionBar\" \
         android:hardwareAccelerated=\"true\" android:supportsRtl=\"true\">\n        \
         <activity android:name=\".MainActivity\" android:exported=\"true\" \
         android:configChanges=\"orientation|screenSize|keyboardHidden\" \
         android:windowSoftInputMode=\"adjustResize\">\n            \
         <intent-filter>\n                \
         <action android:name=\"android.intent.action.MAIN\" />\n                \
         <category android:name=\"android.intent.category.LAUNCHER\" />\n            \
         </intent-filter>\n        </activity>\n    </application>\n</manifest>\n",
        package = options.package,
        label = xml_escape(&options.label),
    )
}

const ICON_FOREGROUND: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<vector xmlns:android=\"http://schemas.android.com/apk/res/android\" \
android:width=\"108dp\" android:height=\"108dp\" \
android:viewportWidth=\"108\" android:viewportHeight=\"108\">\n    \
<path android:fillColor=\"#FFFFFF\" \
android:pathData=\"M34,78 L34,30 L42,30 L66,62 L66,30 L74,30 L74,78 L66,78 L42,46 L42,78 Z\" />\n\
</vector>\n";

const ICON_ADAPTIVE: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<adaptive-icon xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
<background android:drawable=\"@color/ic_launcher_background\" />\n    \
<foreground android:drawable=\"@drawable/ic_launcher_foreground\" />\n\
</adaptive-icon>\n";

const ICON_COLORS: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<resources><color name=\"ic_launcher_background\">#0B0E1A</color></resources>\n";

fn main_activity_kt(package: &str) -> String {
    format!(
        r#"package {package}

import android.app.Activity
import android.os.Bundle
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import java.io.ByteArrayInputStream

/**
 * Generated by `nexac build apk` (NEXA, by Yassin T. Ibrahim).
 * WebView shell serving the bundled web UI from assets/www under
 * https://nexa.local/; anything else is blocked (fully offline, no
 * INTERNET permission). The NEXA sources and compiled bytecode are
 * bundled under assets/app/; this shell does not execute the NEXA
 * VM on-device yet.
 */
class MainActivity : Activity() {{
    private lateinit var webView: WebView

    override fun onCreate(savedInstanceState: Bundle?) {{
        super.onCreate(savedInstanceState)
        webView = WebView(this)
        with(webView.settings) {{
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            useWideViewPort = true
            loadWithOverviewMode = true
        }}
        webView.webViewClient = object : WebViewClient() {{
            override fun shouldInterceptRequest(
                view: WebView,
                request: WebResourceRequest
            ): WebResourceResponse? {{
                val url = request.url
                if (url.host != HOST) {{
                    return WebResourceResponse(
                        "text/plain", "utf-8", 403, "Offline",
                        emptyMap(), ByteArrayInputStream(ByteArray(0))
                    )
                }}
                val path = (url.path ?: "/").removePrefix("/")
                    .ifEmpty {{ "index.html" }}
                if (path.contains("..")) return null
                return try {{
                    val stream = assets.open("www/$path")
                    WebResourceResponse(
                        mimeFor(path), encodingFor(path), 200, "OK",
                        mapOf("Cache-Control" to "no-cache"), stream
                    )
                }} catch (e: Exception) {{
                    WebResourceResponse(
                        "text/plain", "utf-8", 404, "Not Found",
                        emptyMap(),
                        ByteArrayInputStream("not found: $path".toByteArray())
                    )
                }}
            }}
        }}
        setContentView(webView)
        if (savedInstanceState == null) {{
            webView.loadUrl("https://$HOST/index.html")
        }} else {{
            webView.restoreState(savedInstanceState)
        }}
    }}

    override fun onSaveInstanceState(outState: Bundle) {{
        super.onSaveInstanceState(outState)
        webView.saveState(outState)
    }}

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {{
        if (webView.canGoBack()) webView.goBack()
        else @Suppress("DEPRECATION") super.onBackPressed()
    }}

    private fun mimeFor(path: String): String = when {{
        path.endsWith(".html") -> "text/html"
        path.endsWith(".js") || path.endsWith(".mjs") -> "text/javascript"
        path.endsWith(".css") -> "text/css"
        path.endsWith(".wasm") -> "application/wasm"
        path.endsWith(".json") || path.endsWith(".map") -> "application/json"
        path.endsWith(".png") -> "image/png"
        path.endsWith(".jpg") || path.endsWith(".jpeg") -> "image/jpeg"
        path.endsWith(".svg") -> "image/svg+xml"
        path.endsWith(".ttf") -> "font/ttf"
        path.endsWith(".woff") -> "font/woff"
        path.endsWith(".woff2") -> "font/woff2"
        path.endsWith(".nx") || path.endsWith(".txt") || path.endsWith(".md") ->
            "text/plain"
        else -> "application/octet-stream"
    }}

    private fun encodingFor(path: String): String? =
        if (mimeFor(path).startsWith("text/") ||
            mimeFor(path) == "application/json"
        ) "utf-8" else null

    companion object {{
        private const val HOST = "nexa.local"
    }}
}}
"#
    )
}

fn generated_index_html(options: &ApkOptions, source: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{label}</title><style>\
         body{{font-family:system-ui,sans-serif;background:#0b0e1a;color:#e8eaf2;\
         margin:2rem auto;max-width:44rem;padding:0 1rem}}\
         pre{{background:#151a2e;border-radius:.75rem;padding:1rem;overflow:auto}}\
         .note{{color:#9aa3c0}}</style></head><body>\
         <h1>{label}</h1>\
         <p class=\"note\">{package} · version {version} · built with \
         <code>nexac build apk</code> (NEXA, by Yassin T. Ibrahim)</p>\
         <p>The NEXA source and compiled bytecode are bundled in this APK \
         under <code>assets/app/</code>. This shell does not execute the \
         NEXA VM on-device yet; package a web UI with \
         <code>nexac build apk --assets &lt;dir&gt;</code> to show one here.</p>\
         <h2>main.nx</h2><pre>{source}</pre></body></html>\n",
        label = xml_escape(&options.label),
        package = xml_escape(&options.package),
        version = xml_escape(&options.version_name),
        source = xml_escape(source),
    )
}

fn copy_tree(from: &Path, to: &Path) -> Result<usize, String> {
    let mut count = 0;
    let entries = std::fs::read_dir(from)
        .map_err(|e| format!("cannot read assets directory {}: {e}", from.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let dest = to.join(&name);
        if path.is_dir() && !path.is_symlink() {
            std::fs::create_dir_all(&dest)
                .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
            count += copy_tree(&path, &dest)?;
        } else if path.is_file() {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            std::fs::copy(&path, &dest)
                .map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
            count += 1;
        }
    }
    Ok(count)
}

fn collect_files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_files(&path, extension, out);
            } else if path.extension().is_some_and(|ext| ext == extension) {
                out.push(path);
            }
        }
    }
}

fn run_step(tools: &Tools, step: &str, program: &Path, args: &[String]) -> Result<String, String> {
    eprintln!("apk: {step}");
    let path_var = {
        let mut paths = vec![tools.java_home.join("bin")];
        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        std::env::join_paths(paths).unwrap_or_default()
    };
    let output = Command::new(program)
        .args(args)
        .env("JAVA_HOME", &tools.java_home)
        .env("PATH", path_var)
        .output()
        .map_err(|e| format!("cannot run {} ({step}): {e}", program.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut detail = String::new();
        for text in [&stdout, stderr.as_ref()] {
            let tail: Vec<&str> = text.lines().rev().take(20).collect();
            for line in tail.into_iter().rev() {
                detail.push_str("\n  ");
                detail.push_str(line);
            }
        }
        Err(format!("{step} failed ({}){detail}", output.status))
    }
}

fn s(path: &Path) -> String {
    path.display().to_string()
}

/// CRC-32 (IEEE) for ZIP entries.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut value = i as u32;
        for _ in 0..8 {
            value = if value & 1 != 0 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
        }
        *slot = value;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Append a stored (uncompressed) entry to a ZIP/APK in memory.
/// Used to add `classes.dex` to the `aapt2`-linked base APK without
/// depending on a `zip` binary. ZIP64 archives are rejected.
fn zip_append(zip: &[u8], name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let read_u16 =
        |bytes: &[u8], at: usize| -> u16 { u16::from_le_bytes([bytes[at], bytes[at + 1]]) };
    let read_u32 = |bytes: &[u8], at: usize| -> u32 {
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    };
    if zip.len() < 22 {
        return Err("base APK is not a ZIP archive".to_owned());
    }
    // Find the End Of Central Directory record.
    let search_from = zip.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    for at in (search_from..=zip.len() - 22).rev() {
        if read_u32(zip, at) == 0x0605_4B50
            && at + 22 + usize::from(read_u16(zip, at + 20)) == zip.len()
        {
            eocd = Some(at);
            break;
        }
    }
    let eocd = eocd.ok_or("base APK has no ZIP end-of-central-directory")?;
    let entries = read_u16(zip, eocd + 10);
    let cd_size = read_u32(zip, eocd + 12) as usize;
    let cd_offset = read_u32(zip, eocd + 16) as usize;
    if entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        return Err("base APK is ZIP64; refusing to append".to_owned());
    }
    if cd_offset + cd_size != eocd {
        return Err("base APK central directory is malformed".to_owned());
    }
    let crc = crc32(data);
    let name_bytes = name.as_bytes();
    let mut out = Vec::with_capacity(zip.len() + data.len() + 128);
    out.extend_from_slice(&zip[..cd_offset]);
    // Local file header + data (stored, fixed 1980-01-01 timestamp).
    let local_offset = out.len() as u32;
    out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
    out.extend_from_slice(&0u16.to_le_bytes()); // stored
    out.extend_from_slice(&0u16.to_le_bytes()); // time
    out.extend_from_slice(&0x21u16.to_le_bytes()); // date 1980-01-01
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra length
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(data);
    // Old central directory, then the new entry's record.
    let new_cd_offset = out.len() as u32;
    out.extend_from_slice(&zip[cd_offset..cd_offset + cd_size]);
    out.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version made by
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0x0800u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0x21u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra
    out.extend_from_slice(&0u16.to_le_bytes()); // comment
    out.extend_from_slice(&0u16.to_le_bytes()); // disk start
    out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    out.extend_from_slice(&local_offset.to_le_bytes());
    out.extend_from_slice(name_bytes);
    let new_cd_size = (out.len() as u32) - new_cd_offset;
    // End of central directory.
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries + 1).to_le_bytes());
    out.extend_from_slice(&(entries + 1).to_le_bytes());
    out.extend_from_slice(&new_cd_size.to_le_bytes());
    out.extend_from_slice(&new_cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length
    Ok(out)
}

fn debug_keystore(tools: &Tools, work: &Path) -> Result<PathBuf, String> {
    let keystore = home().map_or_else(
        || work.join("debug.keystore"),
        |home| home.join(".android/debug.keystore"),
    );
    if keystore.is_file() {
        return Ok(keystore);
    }
    if let Some(parent) = keystore.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    run_step(
        tools,
        "creating Android debug keystore",
        &tools.java_home.join("bin/keytool"),
        &[
            "-genkeypair".into(),
            "-keystore".into(),
            s(&keystore),
            "-storepass".into(),
            "android".into(),
            "-keypass".into(),
            "android".into(),
            "-alias".into(),
            "androiddebugkey".into(),
            "-keyalg".into(),
            "RSA".into(),
            "-keysize".into(),
            "2048".into(),
            "-validity".into(),
            "10000".into(),
            "-dname".into(),
            "CN=Android Debug,O=Android,C=US".into(),
        ],
    )?;
    Ok(keystore)
}

/// Build the APK. On success returns a one-line summary (package,
/// badging facts, size) for the caller to print; progress goes to
/// stderr. Errors name the failing step and the tool output.
pub fn build_apk(options: &ApkOptions) -> Result<String, String> {
    if !valid_package_id(&options.package) {
        return Err(format!(
            "invalid Android package id `{}` (expected dot-separated segments \
             starting with a letter, e.g. iq.nexa.demo; pass --package)",
            options.package
        ));
    }
    let tools = discover_tools(options.sdk.as_deref())?;
    eprintln!(
        "apk: build-tools {}, platform {}, kotlin lib {}",
        tools.build_tools.display(),
        tools.android_jar.display(),
        tools.kotlin_lib.display()
    );
    let work = std::env::temp_dir().join(format!("nexac-apk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let result = build_apk_in(options, &tools, &work);
    if std::env::var_os("NEXA_APK_KEEP_WORK").is_none() {
        let _ = std::fs::remove_dir_all(&work);
    } else {
        eprintln!("apk: work directory kept at {}", work.display());
    }
    result
}

#[allow(clippy::too_many_lines)] // one linear pipeline, step by step
fn build_apk_in(options: &ApkOptions, tools: &Tools, work: &Path) -> Result<String, String> {
    let assets = work.join("assets");
    let www = assets.join("www");
    let app_assets = assets.join("app");
    for dir in [
        work.join("gen"),
        work.join("classes"),
        work.join("dex"),
        work.join("res/drawable"),
        work.join("res/mipmap-anydpi-v26"),
        work.join("res/values"),
        www.clone(),
        app_assets.clone(),
    ] {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    // Bundled NEXA core: sources + compiled bytecode + metadata.
    let source = std::fs::read_to_string(&options.entry)
        .map_err(|e| format!("cannot read {}: {e}", options.entry.display()))?;
    std::fs::write(app_assets.join("main.nx"), &source)
        .map_err(|e| format!("cannot write bundled main.nx: {e}"))?;
    for (relative, path) in &options.extra_files {
        let dest = app_assets.join(relative);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::copy(path, &dest).map_err(|e| format!("cannot bundle {}: {e}", path.display()))?;
    }
    std::fs::write(app_assets.join("app.nxbc"), &options.bytecode)
        .map_err(|e| format!("cannot write bundled app.nxbc: {e}"))?;
    let metadata = format!(
        "{{\"name\":{:?},\"package\":{:?},\"version\":{:?},\"entry\":\"main.nx\",\
         \"bytecode\":\"app.nxbc\",\"bytecodeBytes\":{},\
         \"builtWith\":\"nexac build apk\"}}\n",
        options.label,
        options.package,
        options.version_name,
        options.bytecode.len()
    );
    std::fs::write(app_assets.join("app.json"), metadata)
        .map_err(|e| format!("cannot write bundled app.json: {e}"))?;
    // Web UI: caller's directory, or a generated source-view page.
    match &options.assets_dir {
        Some(dir) => {
            if !dir.join("index.html").is_file() {
                return Err(format!(
                    "--assets {} has no index.html (the shell loads \
                     https://nexa.local/index.html from assets/www)",
                    dir.display()
                ));
            }
            let count = copy_tree(dir, &www)?;
            eprintln!(
                "apk: bundled {count} web asset file(s) from {}",
                dir.display()
            );
        }
        None => {
            std::fs::write(
                www.join("index.html"),
                generated_index_html(options, &source),
            )
            .map_err(|e| format!("cannot write generated index.html: {e}"))?;
        }
    }
    // Manifest, icon resources, Kotlin shell source.
    std::fs::write(work.join("AndroidManifest.xml"), manifest_xml(options))
        .map_err(|e| format!("cannot write AndroidManifest.xml: {e}"))?;
    for (relative, contents) in [
        ("res/drawable/ic_launcher_foreground.xml", ICON_FOREGROUND),
        ("res/mipmap-anydpi-v26/ic_launcher.xml", ICON_ADAPTIVE),
        ("res/values/colors.xml", ICON_COLORS),
    ] {
        std::fs::write(work.join(relative), contents)
            .map_err(|e| format!("cannot write {relative}: {e}"))?;
    }
    let package_dir = work.join("src").join(options.package.replace('.', "/"));
    std::fs::create_dir_all(&package_dir)
        .map_err(|e| format!("cannot create {}: {e}", package_dir.display()))?;
    let activity = package_dir.join("MainActivity.kt");
    std::fs::write(&activity, main_activity_kt(&options.package))
        .map_err(|e| format!("cannot write MainActivity.kt: {e}"))?;

    let bt = &tools.build_tools;
    run_step(
        tools,
        "aapt2 compile resources",
        &bt.join("aapt2"),
        &[
            "compile".into(),
            "--dir".into(),
            s(&work.join("res")),
            "-o".into(),
            s(&work.join("compiled.zip")),
        ],
    )?;
    run_step(
        tools,
        "aapt2 link base APK",
        &bt.join("aapt2"),
        &[
            "link".into(),
            "-o".into(),
            s(&work.join("base.apk")),
            "-I".into(),
            s(&tools.android_jar),
            "--manifest".into(),
            s(&work.join("AndroidManifest.xml")),
            "--java".into(),
            s(&work.join("gen")),
            "-A".into(),
            s(&assets),
            "--min-sdk-version".into(),
            "26".into(),
            "--target-sdk-version".into(),
            "35".into(),
            "--version-code".into(),
            options.version_code.to_string(),
            "--version-name".into(),
            options.version_name.clone(),
            s(&work.join("compiled.zip")),
        ],
    )?;
    let mut java_sources = Vec::new();
    collect_files(&work.join("gen"), "java", &mut java_sources);
    if !java_sources.is_empty() {
        let mut args: Vec<String> = vec![
            "-source".into(),
            "17".into(),
            "-target".into(),
            "17".into(),
            "-cp".into(),
            s(&tools.android_jar),
            "-d".into(),
            s(&work.join("classes")),
        ];
        args.extend(java_sources.iter().map(|path| s(path)));
        run_step(
            tools,
            "javac generated R.java",
            &tools.java_home.join("bin/javac"),
            &args,
        )?;
    }
    run_step(
        tools,
        "kotlinc WebView shell",
        &tools.java_home.join("bin/java"),
        &[
            "-cp".into(),
            format!("{}/*", tools.kotlin_lib.display()),
            "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler".into(),
            "-no-stdlib".into(),
            "-no-reflect".into(),
            "-cp".into(),
            format!(
                "{}:{}:{}",
                tools.android_jar.display(),
                work.join("classes").display(),
                tools.kotlin_stdlib.display()
            ),
            "-jvm-target".into(),
            "17".into(),
            "-d".into(),
            s(&work.join("classes")),
            s(&activity),
        ],
    )?;
    let mut class_files = Vec::new();
    collect_files(&work.join("classes"), "class", &mut class_files);
    if class_files.is_empty() {
        return Err("kotlinc produced no .class files".to_owned());
    }
    let mut d8_args: Vec<String> = vec![
        "--release".into(),
        "--min-api".into(),
        "26".into(),
        "--lib".into(),
        s(&tools.android_jar),
        "--output".into(),
        s(&work.join("dex")),
    ];
    d8_args.extend(class_files.iter().map(|path| s(path)));
    d8_args.push(s(&tools.kotlin_stdlib));
    run_step(tools, "d8 dex", &bt.join("d8"), &d8_args)?;
    let dex = std::fs::read(work.join("dex/classes.dex"))
        .map_err(|e| format!("d8 produced no classes.dex: {e}"))?;
    let base =
        std::fs::read(work.join("base.apk")).map_err(|e| format!("cannot read base APK: {e}"))?;
    let unsigned = zip_append(&base, "classes.dex", &dex)?;
    std::fs::write(work.join("unsigned.apk"), unsigned)
        .map_err(|e| format!("cannot write unsigned APK: {e}"))?;
    run_step(
        tools,
        "zipalign",
        &bt.join("zipalign"),
        &[
            "-f".into(),
            "4".into(),
            s(&work.join("unsigned.apk")),
            s(&work.join("aligned.apk")),
        ],
    )?;
    let keystore = debug_keystore(tools, work)?;
    if let Some(parent) = options.output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    run_step(
        tools,
        "apksigner sign (debug key)",
        &bt.join("apksigner"),
        &[
            "sign".into(),
            "--ks".into(),
            s(&keystore),
            "--ks-key-alias".into(),
            "androiddebugkey".into(),
            "--ks-pass".into(),
            "pass:android".into(),
            "--key-pass".into(),
            "pass:android".into(),
            // No v4 .idsig sidecar next to the user's APK.
            "--v4-signing-enabled".into(),
            "false".into(),
            "--out".into(),
            s(&options.output),
            s(&work.join("aligned.apk")),
        ],
    )?;
    let verify = run_step(
        tools,
        "apksigner verify",
        &bt.join("apksigner"),
        &["verify".into(), "--verbose".into(), s(&options.output)],
    )?;
    let schemes: Vec<&str> = verify
        .lines()
        .filter(|line| line.contains("scheme") && line.ends_with("true"))
        .collect();
    let badging = run_step(
        tools,
        "aapt2 dump badging",
        &bt.join("aapt2"),
        &["dump".into(), "badging".into(), s(&options.output)],
    )?;
    let package_line = badging.lines().next().unwrap_or("").to_owned();
    let launchable = badging
        .lines()
        .find(|line| line.starts_with("launchable-activity:"))
        .unwrap_or("")
        .to_owned();
    let size = std::fs::metadata(&options.output).map_or(0, |meta| meta.len());
    Ok(format!(
        "built {} ({size} bytes, debug-signed)\n  {package_line}\n  {launchable}\n  \
         apksigner verify: {}",
        options.output.display(),
        if schemes.is_empty() {
            "ok".to_owned()
        } else {
            schemes.join("; ")
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_ids() {
        assert!(valid_package_id("iq.nexa.demo"));
        assert!(valid_package_id("com.example.my_app2"));
        assert!(!valid_package_id("demo"));
        assert!(!valid_package_id("iq.9nexa.demo"));
        assert!(!valid_package_id("iq.nexa.my-app"));
        assert!(!valid_package_id(""));
        assert_eq!(default_package_id("gui-counter"), "iq.nexa.gui_counter");
        assert_eq!(default_package_id("9lives"), "iq.nexa.app9lives");
        assert_eq!(default_package_id(""), "iq.nexa.app");
    }

    #[test]
    fn crc32_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    fn zip_names(zip: &[u8]) -> Vec<String> {
        // Walk local headers; enough for archives zip_append made.
        let mut names = Vec::new();
        let mut at = 0;
        while at + 30 <= zip.len()
            && u32::from_le_bytes([zip[at], zip[at + 1], zip[at + 2], zip[at + 3]]) == 0x0403_4B50
        {
            let name_len = usize::from(u16::from_le_bytes([zip[at + 26], zip[at + 27]]));
            let data_len =
                u32::from_le_bytes([zip[at + 18], zip[at + 19], zip[at + 20], zip[at + 21]])
                    as usize;
            names.push(String::from_utf8_lossy(&zip[at + 30..at + 30 + name_len]).into_owned());
            at += 30 + name_len + data_len;
        }
        names
    }

    #[test]
    fn zip_append_roundtrip() {
        // Empty archive: just an end-of-central-directory record.
        let mut empty = Vec::new();
        empty.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        empty.extend_from_slice(&[0u8; 18]);
        let one = zip_append(&empty, "classes.dex", b"dex-bytes").expect("append one");
        let two = zip_append(&one, "assets/app/main.nx", b"module main;").expect("append two");
        assert_eq!(zip_names(&two), ["classes.dex", "assets/app/main.nx"]);
        assert!(zip_append(b"not a zip", "x", b"y").is_err());
    }

    #[test]
    fn copy_tree_bundles_nested_assets_and_skips_git() {
        let root = std::env::temp_dir().join(format!("nexa-apk-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let from = root.join("www");
        std::fs::create_dir_all(from.join("js")).expect("mkdir js");
        std::fs::create_dir_all(from.join(".git")).expect("mkdir .git");
        std::fs::write(from.join("index.html"), "<h1>hi</h1>").expect("index");
        std::fs::write(from.join("js/app.js"), "1").expect("js");
        std::fs::write(from.join(".git/config"), "secret").expect("git config");
        let to = root.join("out");
        std::fs::create_dir_all(&to).expect("mkdir out");
        assert_eq!(copy_tree(&from, &to).expect("copy"), 2);
        assert!(to.join("index.html").is_file());
        assert!(to.join("js/app.js").is_file());
        assert!(!to.join(".git").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn generated_files_escape_and_name_package() {
        let options = ApkOptions {
            label: "A<B> & \"C\"".into(),
            package: "iq.nexa.demo".into(),
            version_name: "0.1.0".into(),
            version_code: 1,
            entry: PathBuf::from("main.nx"),
            extra_files: Vec::new(),
            bytecode: Vec::new(),
            assets_dir: None,
            sdk: None,
            output: PathBuf::from("demo.apk"),
        };
        let manifest = manifest_xml(&options);
        assert!(manifest.contains("package=\"iq.nexa.demo\""));
        assert!(manifest.contains("A&lt;B&gt; &amp; &quot;C&quot;"));
        let html = generated_index_html(&options, "if a < b { print(\"<x>\"); }");
        assert!(html.contains("&lt;x&gt;"));
        assert!(!html.contains("<x>"));
        assert!(main_activity_kt("iq.nexa.demo").contains("package iq.nexa.demo"));
    }
}
