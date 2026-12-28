// NEXA Studio project templates — starter file sets mirroring
// `nexac new <name> --template cli|web|android|desktop|apple`
// (cli/src/templates.rs in the repository).
//
// Studio projects hold .nx files only, so each template inserts the
// template's NEXA core (src/main.nx there, main.nx here) with a
// header naming the CLI command that scaffolds the full project —
// including the platform shell (Kotlin/WebView, Electron,
// SwiftUI/WKWebView), which a browser page cannot generate or build.
// The cli core runs in the browser engine as-is. The web/android/
// apple cores are std::web servers and the desktop core is a
// std::gui server: a browser page cannot listen on a socket, so
// those are badged code-only here, exactly like the server examples.
export const TEMPLATES = [
  {
    id: "template-cli",
    template: "cli",
    file: "main.nx",
    title: { en: "Template: CLI app", ar: "قالب: تطبيق CLI" },
    desc: {
      en: "nexac new myapp --template cli — runs here in the browser too.",
      ar: "nexac new myapp --template cli — ويشتغل هنا بالمتصفح هم.",
    },
    code: `module main;

// Template: CLI app. Full project (nexa.toml, README):
//   nexac new myapp --template cli
// In Studio there are no program arguments, so the else branch
// prints; locally: nexac run -- World

use std::io;

fn main() -> i32 {
    if io::arg_count() > 0 {
        io::println(&f"Hello, {io::arg(0)}! From myapp.");
    } else {
        io::println(&"Hello from myapp! Pass a name: nexac run -- World");
    }
    return 0;
}
`,
  },
  {
    id: "template-web",
    template: "web",
    file: "main.nx",
    codeOnly: true,
    title: { en: "Template: Web app", ar: "قالب: تطبيق ويب" },
    desc: {
      en: "nexac new myapp --template web — std::web server, run it locally.",
      ar: "nexac new myapp --template web — خادم std::web، شغّله محلياً.",
    },
    code: `module main;

// Template: web app. Full project (nexa.toml, static/, README):
//   nexac new myapp --template web
//   cd myapp && nexac run   ->  http://127.0.0.1:8080
// Code only in the browser: a page cannot listen on a socket.

use std::io;
use std::web;

fn main() -> i32 {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>myapp</h1><p>Powered by NEXA std::web</p>"));
    web::get(&mut router, &"/api/hello", |req| web::json(&"{\\"app\\":\\"myapp\\",\\"ok\\":true}"));
    web::get(&mut router, &"/users/:id", |req| {
        let id = web::param(req, &"id");
        return web::json(&f"{{\\"id\\":\\"{id}\\"}}");
    });
    web::post(&mut router, &"/api/echo", |req| web::json(&req.body));
    web::static_files(&mut router, &"/static", &"static");
    io::println(&"myapp listening on http://127.0.0.1:8080");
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
`,
  },
  {
    id: "template-android",
    template: "android",
    file: "main.nx",
    codeOnly: true,
    title: { en: "Template: Android", ar: "قالب: أندرويد" },
    desc: {
      en: "nexac new myapp --template android — NEXA web core + Kotlin WebView shell (needs Android SDK).",
      ar: "nexac new myapp --template android — نواة ويب NEXA + هيكل Kotlin WebView (يحتاج Android SDK).",
    },
    code: `module main;

// Template: Android. Full project (Kotlin/WebView shell in
// android/, README with build steps):
//   nexac new myapp --template android
// This file is the template's NEXA core (src/main.nx): a std::web
// server the shell's WebView displays. Building/signing the APK
// needs the Android SDK — nexac does not build it itself, and a
// browser page cannot listen on a socket, so this is code only
// here.

use std::io;
use std::web;

fn main() -> i32 {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>myapp</h1><p>Powered by NEXA std::web</p>"));
    web::get(&mut router, &"/api/hello", |req| web::json(&"{\\"app\\":\\"myapp\\",\\"ok\\":true}"));
    web::get(&mut router, &"/users/:id", |req| {
        let id = web::param(req, &"id");
        return web::json(&f"{{\\"id\\":\\"{id}\\"}}");
    });
    web::post(&mut router, &"/api/echo", |req| web::json(&req.body));
    web::static_files(&mut router, &"/static", &"static");
    io::println(&"myapp listening on http://127.0.0.1:8080");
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
`,
  },
  {
    id: "template-desktop",
    template: "desktop",
    file: "main.nx",
    codeOnly: true,
    title: { en: "Template: Desktop", ar: "قالب: سطح مكتب" },
    desc: {
      en: "nexac new myapp --template desktop — std::gui core + Electron shell, run locally.",
      ar: "nexac new myapp --template desktop — نواة std::gui + هيكل Electron، شغّله محلياً.",
    },
    code: `module main;

// Template: desktop. Full project (Electron shell in desktop/,
// README):
//   nexac new myapp --template desktop
//   cd myapp && nexac run   ->  UI at http://127.0.0.1:8080
// This file is the template's NEXA core (src/main.nx), a std::gui
// server. Code only in the browser: a page cannot listen on a
// socket.

use std::gui;
use std::io;

fn main() -> i32 {
    var app = gui::new(&"myapp");
    gui::label(&mut app, &"status", &"Welcome to myapp");
    gui::counter(&mut app, &"count", &"Count", 0);
    gui::button(&mut app, &"reset", &"Reset");
    io::println(&"myapp UI on http://127.0.0.1:8080");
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
`,
  },
  {
    id: "template-apple",
    template: "apple",
    file: "main.nx",
    codeOnly: true,
    title: { en: "Template: Apple", ar: "قالب: آبل" },
    desc: {
      en: "nexac new myapp --template apple — NEXA web core + SwiftUI shell (needs macOS + Xcode).",
      ar: "nexac new myapp --template apple — نواة ويب NEXA + هيكل SwiftUI (يحتاج macOS و Xcode).",
    },
    code: `module main;

// Template: Apple. Full project (SwiftUI/WKWebView shell in
// apple/, README with build steps):
//   nexac new myapp --template apple
// This file is the template's NEXA core (src/main.nx): a std::web
// server the shell displays. Building/signing needs macOS +
// Xcode and an Apple Developer account; a browser page cannot
// listen on a socket, so this is code only here.

use std::io;
use std::web;

fn main() -> i32 {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>myapp</h1><p>Powered by NEXA std::web</p>"));
    web::get(&mut router, &"/api/hello", |req| web::json(&"{\\"app\\":\\"myapp\\",\\"ok\\":true}"));
    web::get(&mut router, &"/users/:id", |req| {
        let id = web::param(req, &"id");
        return web::json(&f"{{\\"id\\":\\"{id}\\"}}");
    });
    web::post(&mut router, &"/api/echo", |req| web::json(&req.body));
    web::static_files(&mut router, &"/static", &"static");
    io::println(&"myapp listening on http://127.0.0.1:8080");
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
`,
  },
];
