//! Project templates for `nexac new <name> --template <kind>`.
//!
//! Templates are embedded in the binary as generated strings so an
//! installed `nexac` needs no template directory. Honest scope:
//! `cli` and `web` projects compile and run with `nexac` alone.
//! `android`, `desktop` and `apple` generate real shell projects
//! (Kotlin/WebView, Electron, SwiftUI/WKWebView) whose NEXA core is
//! the same `src/main.nx`; building/signing those shells needs the
//! platform toolchain (Android SDK, Node/Electron, macOS + Xcode)
//! and is documented in each generated README — `nexac` does not
//! claim to build or sign them itself.

/// Template kinds accepted by `nexac new --template`.
pub const TEMPLATES: &[&str] = &["cli", "web", "android", "desktop", "apple"];

/// Files for one template: `(relative path, contents)` with `{name}`
/// already substituted. `edition` is the supported manifest edition.
#[must_use]
pub fn template_files(kind: &str, name: &str, edition: &str) -> Option<Vec<(String, String)>> {
    let manifest =
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n");
    let gitignore = "/target/\n*.nxbc\nnode_modules/\ndist/\n".to_owned();
    let mut files: Vec<(String, String)> = vec![
        ("nexa.toml".into(), manifest),
        (".gitignore".into(), gitignore),
    ];
    match kind {
        "cli" => {
            files.push(("src/main.nx".into(), cli_main(name)));
            files.push(("README.md".into(), cli_readme(name)));
        }
        "web" => {
            files.push(("src/main.nx".into(), web_main(name)));
            files.push((
                "static/index.html".into(),
                format!(
                    "<!doctype html><title>{name}</title><h1>{name}</h1>\
                     <p>Served by NEXA std::web.</p>\n"
                ),
            ));
            files.push(("README.md".into(), web_readme(name)));
        }
        "android" => {
            files.push(("src/main.nx".into(), web_main(name)));
            files.extend(android_files(name));
        }
        "desktop" => {
            files.push(("src/main.nx".into(), gui_main(name)));
            files.extend(desktop_files(name));
        }
        "apple" => {
            files.push(("src/main.nx".into(), web_main(name)));
            files.extend(apple_files(name));
        }
        _ => return None,
    }
    Some(files)
}

fn cli_main(name: &str) -> String {
    r#"module main;

use std::io;

fn main() -> i32 {
    if io::arg_count() > 0 {
        io::println(&f"Hello, {io::arg(0)}! From __NAME__.");
    } else {
        io::println(&"Hello from __NAME__! Pass a name: nexac run -- World");
    }
    return 0;
}
"#
    .replace("__NAME__", name)
}

fn web_main(name: &str) -> String {
    r#"module main;

use std::io;
use std::web;

fn main() -> i32 {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>__NAME__</h1><p>Powered by NEXA std::web</p>"));
    web::get(&mut router, &"/api/hello", |req| web::json(&"{\"app\":\"__NAME__\",\"ok\":true}"));
    web::get(&mut router, &"/users/:id", |req| {
        let id = web::param(req, &"id");
        return web::json(&f"{{\"id\":\"{id}\"}}");
    });
    web::post(&mut router, &"/api/echo", |req| web::json(&req.body));
    web::static_files(&mut router, &"/static", &"static");
    io::println(&"__NAME__ listening on http://127.0.0.1:8080");
    var code: i32 = 0;
    match web::serve(8080, router) {
        Ok(_) => {}
        Err(message) => {
            io::println(&f"server error: {message}");
            code = 1;
        }
    }
    return code;
}
"#
    .replace("__NAME__", name)
}

fn gui_main(name: &str) -> String {
    r#"module main;

use std::gui;
use std::io;

fn main() -> i32 {
    var app = gui::new(&"__NAME__");
    gui::label(&mut app, &"status", &"Welcome to __NAME__");
    gui::counter(&mut app, &"count", &"Count", 0);
    gui::button(&mut app, &"reset", &"Reset");
    io::println(&"__NAME__ UI on http://127.0.0.1:8080");
    var code: i32 = 0;
    match gui::serve(&mut app, 8080, |app, event| {
        if event.id == "reset" {
            gui::set_number(app, &"count", 0);
        }
    }) {
        Ok(_) => {}
        Err(message) => {
            io::println(&f"gui error: {message}");
            code = 1;
        }
    }
    return code;
}
"#
    .replace("__NAME__", name)
}

fn cli_readme(name: &str) -> String {
    format!(
        "# {name}\n\nA NEXA command-line app.\n\n```sh\nnexac run -- World\nnexac build --target native\n```\n"
    )
}

fn web_readme(name: &str) -> String {
    format!(
        "# {name}\n\nA NEXA web app (std::web server).\n\n```sh\nnexac run\n# open http://127.0.0.1:8080\ncurl http://127.0.0.1:8080/api/hello\n```\n\n\
         Routes: `GET /`, `GET /api/hello`, `GET /users/:id`, `POST /api/echo`, `/static/*`.\n\
         Honest limits: sequential HTTP/1.1-close server, no TLS — put a reverse proxy in front for production.\n"
    )
}

fn android_files(name: &str) -> Vec<(String, String)> {
    vec![
        (
            "android/settings.gradle.kts".into(),
            "pluginManagement { repositories { google(); mavenCentral(); gradlePluginPortal() } }\n\
             dependencyResolutionManagement { repositories { google(); mavenCentral() } }\n\
             rootProject.name = \"app\"\ninclude(\":app\")\n"
                .into(),
        ),
        (
            "android/build.gradle.kts".into(),
            "plugins {\n    id(\"com.android.application\") version \"8.5.2\" apply false\n    \
             id(\"org.jetbrains.kotlin.android\") version \"2.0.20\" apply false\n}\n"
                .into(),
        ),
        (
            "android/app/build.gradle.kts".into(),
            format!(
                "plugins {{\n    id(\"com.android.application\")\n    id(\"org.jetbrains.kotlin.android\")\n}}\n\
                 android {{\n    namespace = \"iq.nexa.{}\"\n    compileSdk = 35\n    \
                 defaultConfig {{\n        applicationId = \"iq.nexa.{}\"\n        minSdk = 26\n        \
                 targetSdk = 35\n        versionCode = 1\n        versionName = \"0.1.0\"\n    }}\n}}\n",
                name.replace('-', "_"),
                name.replace('-', "_")
            ),
        ),
        (
            "android/app/src/main/AndroidManifest.xml".into(),
            format!(
                "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
                 <uses-permission android:name=\"android.permission.INTERNET\" />\n    \
                 <application android:label=\"{name}\" android:usesCleartextTraffic=\"true\">\n        \
                 <activity android:name=\".MainActivity\" android:exported=\"true\">\n            \
                 <intent-filter>\n                <action android:name=\"android.intent.action.MAIN\" />\n                \
                 <category android:name=\"android.intent.category.LAUNCHER\" />\n            </intent-filter>\n        \
                 </activity>\n    </application>\n</manifest>\n"
            ),
        ),
        (
            "android/app/src/main/java/iq/nexa/MainActivity.kt".into(),
            "package iq.nexa\n\nimport android.app.Activity\nimport android.os.Bundle\nimport android.webkit.WebView\n\n\
             /**\n * Shell activity. The NEXA core (src/main.nx) runs as a local\n * std::web server; this WebView shows its UI. Bundle the NEXA\n * WASM build or a native binary per README — nexac does not\n * build/sign the APK itself.\n */\n\
             class MainActivity : Activity() {\n    override fun onCreate(savedInstanceState: Bundle?) {\n        \
             super.onCreate(savedInstanceState)\n        val web = WebView(this)\n        \
             web.settings.javaScriptEnabled = true\n        web.loadUrl(\"http://127.0.0.1:8080/\")\n        \
             setContentView(web)\n    }\n}\n"
                .into(),
        ),
        (
            "README.md".into(),
            format!(
                "# {name} (Android)\n\nNEXA core in `src/main.nx` (std::web server) + Kotlin WebView shell in `android/`.\n\n\
                 ## Build\n1. `nexac check` — verify the NEXA core.\n\
                 2. Open `android/` in Android Studio (SDK 35) and build the APK, or `./gradlew assembleDebug` with the Android SDK installed.\n\
                 3. Ship the NEXA core with the app: build the WASM engine (`studio/build-wasm.sh` in the NEXA repo) into assets, or cross-compile native for `aarch64-linux-android` and start it from the shell — see docs/targets.md in the NEXA repo.\n\n\
                 Honest status: template structure is generated and the NEXA core compiles; the APK build/signing needs your Android SDK and was not verified by nexac.\n"
            ),
        ),
    ]
}

fn desktop_files(name: &str) -> Vec<(String, String)> {
    vec![
        (
            "desktop/package.json".into(),
            format!(
                "{{\n  \"name\": \"{name}\",\n  \"version\": \"0.1.0\",\n  \"main\": \"main.js\",\n  \
                 \"scripts\": {{ \"start\": \"electron .\" }},\n  \
                 \"devDependencies\": {{ \"electron\": \"^31.0.0\" }}\n}}\n"
            ),
        ),
        (
            "desktop/main.js".into(),
            "// Electron shell: starts the NEXA GUI server (src/main.nx,\n\
             // std::gui on 127.0.0.1:8080) and shows it in a window.\n\
             const { app, BrowserWindow } = require('electron');\n\
             const { spawn } = require('child_process');\n\
             let server;\n\
             app.whenReady().then(() => {\n  \
             server = spawn('nexac', ['run', '..'], { stdio: 'inherit' });\n  \
             const win = new BrowserWindow({ width: 1000, height: 720 });\n  \
             setTimeout(() => win.loadURL('http://127.0.0.1:8080/'), 1200);\n});\n\
             app.on('window-all-closed', () => { if (server) server.kill(); app.quit(); });\n"
                .into(),
        ),
        (
            "README.md".into(),
            format!(
                "# {name} (Desktop)\n\nNEXA core in `src/main.nx` (std::gui) + Electron shell in `desktop/`.\n\n\
                 ```sh\nnexac run          # UI at http://127.0.0.1:8080 (no Electron needed)\ncd desktop && npm install && npm start\n```\n\n\
                 For a native binary instead: `nexac build --target native`. Packaging/signing installers is via electron-builder on your machine; nexac does not sign them.\n"
            ),
        ),
    ]
}

fn apple_files(name: &str) -> Vec<(String, String)> {
    vec![
        (
            "apple/App.swift".into(),
            "import SwiftUI\nimport WebKit\n\n\
             // Shell app: shows the NEXA core's local web UI.\n\
             // Building/signing needs macOS + Xcode — see README.\n\
             struct WebView: UIViewRepresentable {\n    \
             func makeUIView(context: Context) -> WKWebView { WKWebView() }\n    \
             func updateUIView(_ view: WKWebView, context: Context) {\n        \
             view.load(URLRequest(url: URL(string: \"http://127.0.0.1:8080/\")!))\n    }\n}\n\n\
             @main\nstruct NEXAApp: App {\n    var body: some Scene {\n        \
             WindowGroup { WebView().ignoresSafeArea() }\n    }\n}\n"
                .into(),
        ),
        (
            "apple/build-nexa-core.sh".into(),
            "#!/bin/sh\n# Build the NEXA core for Apple platforms (run on macOS).\nset -e\n\
             rustup target add aarch64-apple-ios aarch64-apple-darwin\n\
             nexac check ..\n\
             echo \"Core checked. Link the native build into the Xcode project;\"\n\
             echo \"signing/distribution requires your Apple Developer account.\"\n"
                .into(),
        ),
        (
            "README.md".into(),
            format!(
                "# {name} (Apple)\n\nNEXA core in `src/main.nx` (std::web) + SwiftUI/WKWebView shell in `apple/`.\n\n\
                 ## Build (macOS required)\n1. `nexac check` — verify the NEXA core anywhere.\n\
                 2. On a Mac: create an Xcode iOS/macOS app, add `apple/App.swift`, run `apple/build-nexa-core.sh`.\n\
                 3. Sign with your Apple Developer account in Xcode.\n\n\
                 Honest status: NOT verified — this template was generated without macOS/Xcode; Apple builds cannot be produced or signed on Linux/Windows.\n"
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_templates_generate_manifest_and_main() {
        for kind in TEMPLATES {
            let files = template_files(kind, "demo-app", "2026").expect("template");
            assert!(files.iter().any(|(p, _)| p == "nexa.toml"), "{kind}");
            assert!(files.iter().any(|(p, _)| p == "src/main.nx"), "{kind}");
            assert!(files.iter().any(|(p, _)| p == "README.md"), "{kind}");
            assert!(
                files.iter().all(|(_, c)| !c.contains("{name}")),
                "{kind} left a placeholder"
            );
        }
        assert!(template_files("nope", "x", "2026").is_none());
    }
}
