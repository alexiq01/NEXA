// NEXA Studio example gallery.
// Every program here runs on the current WASM engine (the Node smoke
// test, studio/tests/wasm-smoke.mjs, executes all of them), except
// the `codeOnly: true` server examples at the end: a browser page
// cannot listen on a socket, so those are read-and-run-locally code
// (the smoke test compile-checks them instead of executing them,
// and the gallery badges them honestly). Project templates live in
// studio/templates.js, mirroring `nexac new --template ...`.
// Browser-friendly: none of them read stdin or command-line
// arguments, so they run as-is in the WASM playground. The repo's
// interactive originals live in examples/ (calculator.nx and
// guessing_game.nx there read stdin/args).
// An example with a `files` array is a multi-file project: opening
// it adds every file to the project and Run executes the entry
// (`file`) with its sibling modules resolved in the browser.
export const EXAMPLES = [
  {
    id: "hello",
    file: "hello.nx",
    title: { en: "Hello, NEXA", ar: "مرحباً NEXA" },
    desc: {
      en: "Your first program: variables, arithmetic and print.",
      ar: "أول برنامج: متغيرات وحساب وطباعة.",
    },
    code: `module main;

// Welcome to NEXA Studio! Press Run (Ctrl+Enter).
fn main() -> i32 {
    let a: i64 = 100;
    let b: i64 = 200;
    let result = a + b;

    print("NEXA is running!");
    print(result);

    return 0;
}
`,
  },
  {
    id: "calculator",
    file: "calculator.nx",
    title: { en: "Calculator", ar: "حاسبة" },
    desc: {
      en: "A calculate() function with + - * / % ^ and error strings.",
      ar: "دالة calculate() تدعم + - * / % ^ ورسائل خطأ.",
    },
    code: `module main;

// Integer calculator. The repo version (examples/calculator.nx)
// reads "6 * 7" from stdin/args; this Studio version calls
// calculate() directly so it runs in the browser.

use std::math;
use std::strings;

fn calculate(left: i64, op: &String, right: i64) -> String {
    if strings::equals(op, &"+") {
        return strings::to_string(left + right);
    }
    if strings::equals(op, &"-") {
        return strings::to_string(left - right);
    }
    if strings::equals(op, &"*") {
        return strings::to_string(left * right);
    }
    if strings::equals(op, &"/") {
        if right == 0 {
            return "error: division by zero";
        }
        return strings::to_string(left / right);
    }
    if strings::equals(op, &"%") {
        if right == 0 {
            return "error: division by zero";
        }
        return strings::to_string(left % right);
    }
    if strings::equals(op, &"^") {
        if right < 0 {
            return "error: negative exponent";
        }
        return strings::to_string(math::pow_i64(left, right));
    }
    return "error: unknown operator " + *op;
}

fn show(left: i64, op: &String, right: i64) {
    print(strings::to_string(left) + " " + *op + " " + strings::to_string(right) + " = " + calculate(left, op, right));
}

fn main() -> i32 {
    show(6, &"*", 7);
    show(100, &"/", 4);
    show(2, &"^", 10);
    show(17, &"%", 5);
    show(1, &"/", 0);
    return 0;
}
`,
  },
  {
    id: "guessing",
    file: "guessing_game.nx",
    title: { en: "Guessing game", ar: "لعبة التخمين" },
    desc: {
      en: "Binary search hunts the secret number (seed 42 picks 28).",
      ar: "بحث ثنائي يطارد الرقم السرّي (seed 42 يختار 28).",
    },
    code: `module main;

// Guess the secret number between 1 and 100.
// The repo version (examples/guessing_game.nx) reads your guesses
// from stdin; here a binary-search player guesses automatically so
// it runs in the browser. Seed 42 always picks 28.

fn secret_for_seed(seed: i64) -> i64 {
    // Classic glibc-style LCG; state stays below 2^31 so the
    // multiplication cannot overflow i64.
    var state = seed % 2147483648;
    if state < 0 {
        state = -state;
    }
    state = (state * 1103515245 + 12345) % 2147483648;
    return state % 100 + 1;
}

use std::strings;

fn main() -> i32 {
    let secret = secret_for_seed(42);
    print("I picked a number between 1 and 100. Guess it!");
    var low: i64 = 1;
    var high: i64 = 100;
    var attempts: i64 = 0;
    while true {
        let guess = (low + high) / 2;
        attempts += 1;
        print("Guess " + strings::to_string(attempts) + ": " + strings::to_string(guess));
        if guess < secret {
            print("Too low.");
            low = guess + 1;
        } else if guess > secret {
            print("Too high.");
            high = guess - 1;
        } else {
            print("Correct! You needed " + strings::to_string(attempts) + " attempt(s).");
            return 0;
        }
    }
    return 0;
}
`,
  },
  {
    id: "generics",
    file: "generics.nx",
    title: { en: "Generics & structs", ar: "Generics و structs" },
    desc: {
      en: "Generic functions, a generic Box<T>, enums and match.",
      ar: "دوال generic و Box<T> و enum و match.",
    },
    code: `module main;

// Generics are monomorphized: identity<i64> and identity<String>
// become separate concrete functions at compile time.

struct Box<T> {
    value: T,
}

enum Shape {
    Circle(f64),
    Empty,
}

fn identity<T>(value: T) -> T {
    return value;
}

fn wrap<T>(value: T) -> Box<T> {
    return Box { value: value };
}

fn unwrap<T>(boxed: Box<T>) -> T {
    return boxed.value;
}

fn describe(shape: Shape) -> String {
    match shape {
        Circle(r) => "circle",
        Empty => "empty",
    }
}

fn main() -> i32 {
    print(identity(41) + 1);
    print(identity("generic String"));
    print(unwrap(wrap(7)));
    print(describe(Shape::Circle(2.5)));
    print(describe(Shape::Empty));
    let values = [10, 20, 30];
    var total: i64 = 0;
    for value in values {
        total += value;
    }
    print(total);
    return 0;
}
`,
  },
  {
    id: "tasks",
    file: "tasks.nx",
    title: { en: "Tasks & channels", ar: "مهام وقنوات" },
    desc: {
      en: "spawn/await workers plus a producer-consumer channel.",
      ar: "عمّال بـ spawn/await وقناة منتج-مستهلك.",
    },
    code: `module main;

// Tasks: spawn starts a task fn, await collects its result.
// Channels pass values between tasks; clone() shares the queue.

task fn worker(id: i64) -> i64 {
    return id * 14;
}

task fn producer(ch: Channel<i64>) {
    var i: i64 = 1;
    while i <= 3 {
        ch.send(i * 10);
        i += 1;
    }
    ch.close();
}

fn main() -> i32 {
    let a = spawn worker(1);
    let b = spawn worker(2);
    print(await a + await b);

    let ch: Channel<i64> = channel();
    let h = spawn producer(ch.clone());
    var sum: i64 = 0;
    var n: i64 = 0;
    while n < 3 {
        sum += ch.recv();
        n += 1;
    }
    await h;
    print(sum);
    return 0;
}
`,
  },
  {
    id: "strings",
    file: "strings.nx",
    title: { en: "Strings & collections", ar: "نصوص ومجموعات" },
    desc: {
      en: "std::strings, Option with match, Vector<String> sorting.",
      ar: "std::strings و Option مع match وترتيب Vector<String>.",
    },
    code: `module main;

// Standard library strings and collections.
// Errors are values (Option/Result), not exceptions.

use std::collections;
use std::core;
use std::strings;

fn main() -> i32 {
    let text: String = "  Hello, NEXA  ";
    print(strings::len(&text));
    print(strings::trim(&text));
    print(strings::to_upper(&strings::trim(&text)));
    print(strings::contains(&text, &"NEXA"));
    match strings::parse_int(&"-42") {
        Some(value) => print(value),
        None => print("not a number"),
    }
    var names = collections::new_str();
    collections::push_str(&mut names, "bob");
    collections::push_str(&mut names, "ana");
    collections::sort_str(&mut names);
    print(strings::join(&names, &", "));
    let maybe: Option<i64> = None;
    print(core::unwrap_or(maybe, 9));
    return 0;
}
`,
  },
  {
    id: "json",
    file: "json.nx",
    title: { en: "JSON (std::json)", ar: "JSON (std::json)" },
    desc: {
      en: "Validate, read members and encode JSON with std::json.",
      ar: "فحص وقراءة وبناء JSON بواسطة std::json.",
    },
    code: `module main;

// Standard library JSON: validate, read members, and encode.
// std::json is pure NEXA and runs in the browser engine as-is.

use std::collections;
use std::core;
use std::json;

fn main() -> i32 {
    let doc = "{\\"name\\": \\"Yassin\\", \\"age\\": 30, \\"admin\\": true}";
    print(json::is_valid(&doc));
    print(core::unwrap_or_str(json::get_string(&doc, &"name"), "?"));
    print(core::unwrap_or_i64(json::get_int(&doc, &"age"), -1));
    match json::get_bool(&doc, &"admin") {
        Some(value) => print(value),
        None => print("missing"),
    }

    var keys = collections::new_str();
    collections::push_str(&mut keys, "lang");
    collections::push_str(&mut keys, "version");
    var values = collections::new_str();
    collections::push_str(&mut values, "NEXA");
    collections::push_str(&mut values, "0.4.0");
    print(json::encode_object_str(&keys, &values));

    match json::parse_int_array(&"[1, 2, 3]") {
        Some(numbers) => print(collections::sum_i64(&numbers)),
        None => print("not an int array"),
    }
    match json::validate(&"{\\"broken\\": }") {
        Ok(_) => print("valid"),
        Err(message) => print(message),
    }
    return 0;
}
`,
  },
  {
    id: "pipeline",
    file: "pipeline.nx",
    title: { en: "Channel pipeline", ar: "خط أنابيب القنوات" },
    desc: {
      en: "Producer → squaring stage → main, linked by two channels.",
      ar: "منتج ← مرحلة تربيع ← الرئيسي، مربوطة بقناتين.",
    },
    code: `module main;

// A two-stage pipeline: a producer task sends 1..=4, a stage task
// squares each value, and main collects the results. Channels are
// cloned to share the same queue with each task.

task fn producer(ch: Channel<i64>) {
    var i: i64 = 1;
    while i <= 4 {
        ch.send(i);
        i += 1;
    }
    ch.close();
}

task fn squarer(input: Channel<i64>, output: Channel<i64>) {
    var n: i64 = 0;
    while n < 4 {
        let value = input.recv();
        output.send(value * value);
        n += 1;
    }
    output.close();
}

fn main() -> i32 {
    let raw: Channel<i64> = channel();
    let squared: Channel<i64> = channel();
    let p = spawn producer(raw.clone());
    let s = spawn squarer(raw.clone(), squared.clone());
    var total: i64 = 0;
    var n: i64 = 0;
    while n < 4 {
        let value = squared.recv();
        print(value);
        total += value;
        n += 1;
    }
    await p;
    await s;
    print(total);
    return 0;
}
`,
  },
  {
    id: "closures",
    file: "closures.nx",
    title: { en: "Closures", ar: "الدوال المغلقة" },
    desc: {
      en: "Anonymous functions |x| x + 1, captures, map/fold/filter (v0.4).",
      ar: "دوال مجهولة |x| x + 1 مع الالتقاط و map/fold/filter (v0.4).",
    },
    code: `module main;

// Closures (v0.4): |x| x + 1, captures, and higher-order functions.
// Captures are by value; a captured var keeps its state between
// calls, but the outer variable is unchanged.

use std::collections;

fn make_adder(n: i64) -> fn(i64) -> i64 {
    return |x| x + n;
}

fn main() -> i32 {
    let inc = |x: i64| x + 1;
    print(inc(41));

    let add_five = make_adder(5);
    print(add_five(37));

    var count = 0;
    let bump = || {
        count += 1;
        return count;
    };
    print(bump());
    print(bump());
    print(count);

    var values: Vector<i64> = [3, 1, 4, 1, 5];
    let doubled = collections::map(&values, |x| *x * 2);
    print(collections::fold(&doubled, 0, |acc, x| acc + *x));
    let evens = collections::filter_i64(&values, |x| x % 2 == 0);
    print(collections::len(&evens));

    return 0;
}
`,
  },
  {
    id: "traits",
    file: "traits.nx",
    title: { en: "Traits & impl", ar: "السمات والتنفيذ" },
    desc: {
      en: "One Area trait, implemented for Circle and Square.",
      ar: "سمة Area وحدة، منفّذة للدائرة والمربع.",
    },
    code: `module main;

// Traits: a shared behaviour contract, implemented per type.
// Method calls dispatch on the receiver type: c.area(), s.area().

trait Area {
    fn area(self: &Self) -> f64;
}

struct Circle {
    radius: f64,
}

struct Square {
    side: f64,
}

impl Area for Circle {
    fn area(self: &Self) -> f64 {
        return 3.14159 * self.radius * self.radius;
    }
}

impl Area for Square {
    fn area(self: &Self) -> f64 {
        return self.side * self.side;
    }
}

fn main() -> i32 {
    let c = Circle { radius: 1.0 };
    let s = Square { side: 3.0 };
    print(c.area());
    print(s.area());
    return 0;
}
`,
  },
  {
    id: "crypto",
    file: "crypto.nx",
    title: { en: "Crypto, base64, datetime", ar: "تشفير و base64 وتاريخ" },
    desc: {
      en: "std::crypto SHA-256, std::base64 and std::datetime (v0.4).",
      ar: "SHA-256 من std::crypto و base64 والتاريخ (v0.4).",
    },
    code: `module main;

// Standard library v0.4 modules, all pure NEXA:
// crypto (SHA-256), base64, datetime (UTC ISO-8601).

use std::base64;
use std::core;
use std::crypto;
use std::datetime;

fn main() -> i32 {
    // FIPS 180-4 test vector for "abc".
    print(crypto::sha256(&"abc"));
    print(base64::encode(&"NEXA Studio"));
    print(core::unwrap_or_str(base64::decode(&"TkVYQQ=="), "?"));

    let when = datetime::from_unix_seconds(1735689600);
    print(datetime::format_iso8601(&when));
    print(datetime::is_leap_year(2024));
    return 0;
}
`,
  },
  {
    id: "multifile",
    file: "main.nx",
    title: { en: "Multi-file project", ar: "مشروع متعدد الملفات" },
    desc: {
      en: "main.nx imports geometry.nx: pub struct, enum and functions.",
      ar: "main.nx يستورد geometry.nx: بنية وتعداد ودوال pub.",
    },
    files: [
      {
        name: "main.nx",
        content: `module main;

// Multi-file project: this entry file imports the sibling module
// in geometry.nx. Press Run — the whole project is sent to the
// WASM engine and the import resolves in the browser.
// Try breaking geometry.nx: the diagnostic names that file.

use geometry;
use geometry::area as rect_area;

fn main() -> i32 {
    let r = geometry::Rect { width: 6, height: 7 };
    print(rect_area(&r));
    print(geometry::describe(&r));
    match geometry::classify(&r) {
        geometry::Shape::Square => print("square"),
        geometry::Shape::Rectangle => print("rectangle"),
    }
    return 0;
}
`,
      },
      {
        name: "geometry.nx",
        content: `module geometry;

// Sibling module: only pub items are visible from main.nx.
// This file can import std:: modules of its own, too.

use std::strings;

pub struct Rect {
    pub width: i64,
    pub height: i64,
}

pub enum Shape {
    Square,
    Rectangle,
}

pub fn area(r: &Rect) -> i64 {
    return r.width * r.height;
}

pub fn classify(r: &Rect) -> Shape {
    if r.width == r.height {
        return Shape::Square;
    }
    return Shape::Rectangle;
}

pub fn describe(r: &Rect) -> String {
    return "rect " + strings::to_string(r.width) + "x" +
        strings::to_string(r.height) + " = " + strings::to_string(area(r));
}
`,
      },
    ],
  },
  {
    id: "dyn-trait",
    file: "dyn_trait.nx",
    title: { en: "Trait objects (dyn)", ar: "كائنات السمات (dyn)" },
    desc: {
      en: "&dyn Shape fat pointers: one collection, many concrete types, runtime dispatch.",
      ar: "&dyn Shape: مجموعة وحدة وأنواع مختلفة وإرسال وقت التشغيل.",
    },
    code: `module main;

// Borrowed trait objects: &dyn Trait is a fat pointer
// { data, vtable } and method calls dispatch at runtime, so one
// collection can hold different concrete types. Bare dyn Trait
// is not a value type (there is no owning box type yet).
// Same program as examples/dyn_trait.nx in the repository.

trait Shape {
    fn area(self: &Self) -> i64;
    fn name(self: &Self) -> String;
}

trait Counter {
    fn bump(self: &mut Self) -> i64;
}

struct Square {
    side: i64,
}

struct Rect {
    w: i64,
    h: i64,
}

struct Tally {
    n: i64,
}

impl Shape for Square {
    fn area(self: &Self) -> i64 {
        return self.side * self.side;
    }
    fn name(self: &Self) -> String {
        return "square";
    }
}

impl Shape for Rect {
    fn area(self: &Self) -> i64 {
        return self.w * self.h;
    }
    fn name(self: &Self) -> String {
        return "rect";
    }
}

impl Counter for Tally {
    fn bump(self: &mut Self) -> i64 {
        self.n += 1;
        return self.n;
    }
}

fn describe(shape: &dyn Shape) {
    print(shape.name());
    print(shape.area());
}

fn main() -> i32 {
    let square = Square { side: 3 };
    let rect = Rect { w: 2, h: 5 };
    describe(&square);
    describe(&rect);
    // Heterogeneous collection of trait objects.
    let shapes: Vector<&dyn Shape> = [&square, &rect];
    var total: i64 = 0;
    for shape in shapes {
        total += shape.area();
    }
    print(total);
    // &mut dyn: &mut self methods mutate through the vtable.
    var tally = Tally { n: 10 };
    let counter: &mut dyn Counter = &mut tally;
    print(counter.bump());
    print(counter.bump());
    print(tally.n);
    return 0;
}
`,
  },
  {
    id: "async-await",
    file: "async_await.nx",
    title: { en: "async fn & await", ar: "async fn و await" },
    desc: {
      en: "Calling an async fn spawns its task and returns a handle; await collects it.",
      ar: "استدعاء async fn يشغّل مهمتها ويرجع مقبض؛ await يجمع النتيجة.",
    },
    code: `module main;

// async fn: calling an async function spawns its task eagerly
// and returns a Task<T> handle; await collects the result.
// This is not a lazy future: work starts at the call, exactly
// like spawn on a task fn. await also works inside another
// async function. Same program as examples/async_await.nx.

async fn double(x: i64) -> i64 {
    sleep_ms(1);
    return x * 2;
}

async fn quadruple(x: i64) -> i64 {
    let handle = double(x);
    let doubled = await handle;
    return doubled * 2;
}

fn main() -> i32 {
    // Direct call returns the handle; await it inline.
    print(await double(21));
    // Nested await inside an async fn.
    print(await quadruple(10));
    // spawn on an async fn is equivalent to calling it.
    let handle = spawn double(5);
    print(await handle);
    return 0;
}
`,
  },
  {
    id: "recursive-closure",
    file: "recursive_closure.nx",
    title: { en: "Recursive closures", ar: "الدوال المغلقة التكرارية" },
    desc: {
      en: "A closure that calls itself: annotate the fn type, then fib/factorial.",
      ar: "دالة مغلقة تنادي نفسها: حدّد نوع fn وبعدين fib والمضروب.",
    },
    code: `module main;

// Self-recursive closures: the binding's fn type must be written
// out so the closure can name itself inside its own body, and
// the binding must be immutable (let, not var).

fn main() -> i32 {
    let fib: fn(i64) -> i64 = |n| {
        if n < 2 { return n; }
        return fib(n - 1) + fib(n - 2);
    };
    print(fib(15));

    let label: String = "fact";
    let fact: fn(i64) -> i64 = |n| {
        if n <= 1 { return 1; }
        return n * fact(n - 1);
    };
    print(label);
    print(fact(10));
    return 0;
}
`,
  },
  {
    id: "web-app",
    file: "web_app.nx",
    codeOnly: true,
    title: { en: "Web app server (local)", ar: "خادم ويب (محلي)" },
    desc: {
      en: "Code only in the browser: a server cannot listen here. Run locally with nexac, then open 127.0.0.1:8080.",
      ar: "كود فقط بالمتصفح: الخادم ما يكدر يستمع هنا. شغّله محلياً بـ nexac وافتح 127.0.0.1:8080.",
    },
    code: `module main;

// A web app with std::web: HTML page, JSON API, path parameter.
//
// This is a server program: it cannot run in the browser engine
// (a web page cannot listen on a socket). Run it locally instead:
//   nexac run web_app.nx
// then open http://127.0.0.1:8080/ or curl the API:
//   curl http://127.0.0.1:8080/api/hello
//   curl http://127.0.0.1:8080/users/42
// The full version (static files, WebSocket echo) is in
// examples/web_app/ in the repository.

use std::json;
use std::web;

fn main() -> i32 {
    var router = web::router();
    web::get(&mut router, &"/", |request| {
        return web::html(&"<!DOCTYPE html><title>NEXA web app</title><h1>Hello from NEXA</h1><p>Try <a href=\\"/api/hello\\">/api/hello</a> or <a href=\\"/users/42\\">/users/42</a>.</p>");
    });
    web::get(&mut router, &"/api/hello", |request| {
        return web::json(&"{\\"message\\":\\"hello from NEXA\\"}");
    });
    web::get(&mut router, &"/users/:id", |request| {
        let id = web::param(request, &"id");
        let body = f"{{\\"id\\":{json::quote(&id)}}}";
        return web::json(&body);
    });

    print("web app: open http://127.0.0.1:8080/ in your browser");
    var code: i32 = 0;
    match web::serve(8080, router) {
        Ok(_) => {}
        Err(message) => {
            // In the browser engine this is the honest stub error:
            // TCP listening is not available there.
            print(message);
            code = 1;
        }
    }
    return code;
}
`,
  },
  {
    id: "gui-counter",
    file: "gui_counter.nx",
    codeOnly: true,
    title: { en: "GUI counter (local)", ar: "عداد GUI (محلي)" },
    desc: {
      en: "Code only in the browser: std::gui serves its UI over HTTP from NEXA itself. Run locally with nexac run.",
      ar: "كود فقط بالمتصفح: std::gui تقدّم واجهتها عبر HTTP من NEXA نفسها. شغّلها محلياً بـ nexac run.",
    },
    code: `module main;

// std::gui counter: a localhost web UI served by NEXA itself.
//
// Run it, then open the printed URL in a browser:
//   nexac run examples/gui_counter.nx
//   nexac run examples/gui_counter.nx -- 9090   (choose the port)
//   nexac build examples/gui_counter.nx && ./gui_counter
//
// The counter +/- buttons and the name input are synced into the
// App before the handler runs; the handler only reacts to the
// "add" and "clear" buttons and refreshes the status label. This
// is a development UI in your browser, not native widgets — see
// the honest limits at the top of std/gui.nx.

use std::gui;
use std::io;
use std::strings;

fn refresh(app: &mut gui::App) {
    let count = gui::number(app, &"count");
    gui::set_text(app, &"status", &f"Counter is {count}. Type a name and press Add.");
}

fn main() -> i32 {
    var port: i64 = 8080;
    if io::arg_count() > 0 {
        match strings::parse_int(&io::arg(0)) {
            Some(value) => {
                port = value;
            }
            None => {
                print("usage: gui_counter [port]");
                return 2;
            }
        }
    }

    var app = gui::new(&"NEXA GUI counter");
    gui::label(&mut app, &"status", &"Counter is 0. Type a name and press Add.");
    gui::counter(&mut app, &"count", &"Count", 0);
    gui::text_input(&mut app, &"name", &"Name", &"");
    gui::button(&mut app, &"add", &"Add name to list");
    gui::button(&mut app, &"clear", &"Clear list");
    gui::list(&mut app, &"names", &"Names");

    var code: i32 = 0;
    match gui::serve(&mut app, port, |app, event| {
        if event.id == "add" {
            let name = strings::trim(&gui::value(app, &"name"));
            if strings::len(&name) > 0 {
                gui::add_item(app, &"names", &name);
                gui::set_value(app, &"name", &"");
            }
        }
        if event.id == "clear" {
            gui::clear_list(app, &"names");
        }
        refresh(app);
    }) {
        Ok(_) => {}
        Err(message) => {
            print(message);
            code = 1;
        }
    }
    return code;
}
`,
  },
  {
    id: "box-dyn-trait",
    file: "box_dyn_trait.nx",
    title: { en: "Box<dyn Trait>", ar: "Box<dyn Trait>" },
    desc: {
      en: "Owned trait objects: return and store heterogeneous values.",
      ar: "كائنات مملوكة: ترجع وتنحفظ بمجموعات.",
    },
    code: `module main;

// Owned trait objects: \`Box<dyn Trait>\` (v1.1).
//
// \`&dyn Trait\` (see dyn_trait.nx) borrows a value that lives
// somewhere else. \`Box<dyn Trait>\` owns the concrete value on the
// heap, so trait objects can be returned from functions, stored in
// collections, and outlive the scope that created them. Method
// calls dispatch through the vtable exactly like \`&dyn Trait\`, and
// dropping the box drops the concrete value and frees the heap
// allocation.
//
// A box is created by coercion: wherever a \`Box<dyn Trait>\` is
// expected (annotation, return type, argument, vector element,
// struct field), an owned value of a type implementing the trait
// is boxed automatically. \`value as Box<dyn Trait>\` also works.
// There is no \`Box::new(...)\`; \`Box<T>\` for a non-\`dyn\` \`T\` is
// still an ordinary user struct name, as before.

trait Shape {
    fn area(self: &Self) -> i64;
    fn name(self: &Self) -> String;
}

trait Counter {
    fn bump(self: &mut Self) -> i64;
}

struct Square {
    side: i64,
}

struct Rect {
    w: i64,
    h: i64,
}

// Owns heap data (a String); dropping the box must drop it too.
struct Label {
    text: String,
}

struct Tally {
    n: i64,
}

impl Shape for Square {
    fn area(self: &Self) -> i64 {
        return self.side * self.side;
    }

    fn name(self: &Self) -> String {
        return "square";
    }
}

impl Shape for Rect {
    fn area(self: &Self) -> i64 {
        return self.w * self.h;
    }

    fn name(self: &Self) -> String {
        return "rect";
    }
}

impl Shape for Label {
    fn area(self: &Self) -> i64 {
        return 7;
    }

    fn name(self: &Self) -> String {
        return "label";
    }
}

impl Counter for Tally {
    fn bump(self: &mut Self) -> i64 {
        self.n += 1;
        return self.n;
    }
}

// Returning an owned trait object: the caller decides nothing
// about the concrete type.
fn make_shape(which: i64) -> Box<dyn Shape> {
    if which == 0 {
        return Square { side: 4 };
    }
    return Rect { w: 3, h: 6 };
}

fn describe(shape: &dyn Shape) {
    print(shape.name());
    print(shape.area());
}

fn main() -> i32 {
    // Heterogeneous owned collection: each element is boxed by
    // coercion to the vector's element type.
    let shapes: Vector<Box<dyn Shape>> = [Square { side: 3 }, Rect { w: 2, h: 5 }, Label { text: "owned" }];
    var total: i64 = 0;
    for shape in shapes {
        describe(&shape);
        total += shape.area();
    }
    print(total);

    // Box returned from a function; method calls go straight
    // through the box.
    let made = make_shape(1);
    print(made.name());
    print(made.area());

    // Cast form of boxing.
    let casted = Square { side: 5 } as Box<dyn Shape>;
    print(casted.area());

    // \`&mut self\` methods need a mutable box (\`var\`).
    var counter: Box<dyn Counter> = Tally { n: 10 };
    print(counter.bump());
    print(counter.bump());
    return 0;
}
`,
  },
  {
    id: "macros",
    file: "macros.nx",
    title: { en: "Macros", ar: "الماكرو" },
    desc: {
      en: "Declarative macro_rules! with fragments and repetition.",
      ar: "ماكرو macro_rules! تعريفي.",
    },
    code: `module main;

// Declarative macros (v1.1): \`macro_rules!\` definitions with
// token-pattern matchers, expanded by the parser before semantic
// analysis. Macros must be defined before use, in the same file,
// and can be invoked in expression, statement and top-level item
// position. An item expansion may produce several items.
//
// Matcher metavariables \`$name:kind\`:
//   expr     an expression (validated by parsing it)
//   ty       a type (validated by parsing it)
//   ident    one identifier
//   literal  one literal token
//   block    one { ... } block
//   tt       one token tree (token or balanced group)
// One level of repetition: \`$( ... ),*\` in the matcher binds a
// metavariable once per iteration; the same form in the
// transcriber repeats it. \`*\` is zero or more, \`+\` one or more,
// \`?\` zero or one; the separator token is optional. \`$$\` is a
// literal \`$\`.
//
// Honest limits: expansion is token-based and unhygienic (names a
// transcriber introduces can collide with call-site names — wrap
// statement expansions in a block and use distinctive names), and
// there is no automatic parenthesization, so parenthesize
// substituted expressions as below. No type/pattern-position
// invocations and no nested repetitions. Note: \`nexac fmt\`
// formats the expanded program, so it inlines invocations and
// drops the definitions — keep a copy before formatting a file
// that defines macros.

macro_rules! twice {
    ($e:expr) => { ($e) + ($e) };
    ($e:expr, $n:expr) => { ($e) * ($n) };
}

macro_rules! sum {
    ($($e:expr),*) => { 0 $(+ ($e))* };
}

macro_rules! zero_of {
    ($t:ty) => { 0 as $t };
}

macro_rules! log_pair {
    ($a:expr, $b:expr) => {
        print($a);
        print($b);
    };
}

// Item macro: generates a function.
macro_rules! make_adder {
    ($name:ident, $n:expr) => {
        fn $name(x: i64) -> i64 {
            return x + $n;
        }
    };
}

make_adder!(add_five, 5);

fn main() -> i32 {
    print(twice!(21));
    print(twice!(10, 3));
    print(sum!(1, 2, 3, 4));
    print(sum!());
    print(zero_of!(i64));
    print(add_five(37));
    // Statement macro expanding to two statements.
    log_pair!(100, 200);
    // Macros nest: an expr capture may contain an invocation.
    print(twice!(sum!(1, 2)));
    return 0;
}
`,
  },
  {
    id: "patterns",
    file: "patterns.nx",
    title: { en: "Patterns", ar: "الأنماط" },
    desc: {
      en: "Or-patterns, struct/tuple destructuring, guards.",
      ar: "أنماط | وتفكيك structs وtuples.",
    },
    code: `module main;

// Patterns (v1.1): nested patterns, or-patterns, struct and tuple
// destructuring, negative literal patterns. Match guards already
// existed; they combine with all of these.
//
// Or-pattern alternatives must bind exactly the same names with
// the same types (\`Ok(x) | Err(x)\` is fine; \`Ok(x) | Err(y)\` is
// an error), and every alternative counts for exhaustiveness.

struct Point {
    x: i64,
    y: i64,
}

enum Shape {
    Rect {
        w: i64,
        h: i64,
    },
    Dot,
}

fn classify(n: i64) -> String {
    match n {
        -1 => "minus one",
        0 => "zero",
        1 | 2 | 3 => "small",
        x if x > 100 => "big",
        _ => "other",
    }
}

fn main() -> i32 {
    print(classify(-1));
    print(classify(0));
    print(classify(2));
    print(classify(500));
    print(classify(42));

    // Or-pattern with a shared binding.
    let result: Result<i64, i64> = Ok(9);
    let value = match result {
        Ok(x) | Err(x) => x,
    };
    print(value);

    // Nested patterns: variant inside Option, literal inside Some.
    let nested: Option<Option<i64>> = Some(Some(5));
    let found = match nested {
        Some(Some(5)) => "five",
        Some(Some(_)) => "some number",
        Some(None) => "inner none",
        None => "none",
    };
    print(found);

    // Nested or-pattern.
    let maybe: Option<i64> = Some(2);
    let label = match maybe {
        Some(1 | 2) => "one or two",
        Some(_) => "other number",
        None => "none",
    };
    print(label);

    // Struct destructuring; \`..\` ignores the remaining fields.
    // Without \`..\` every field must be mentioned.
    let point = Point { x: 3, y: 4 };
    let sum = match point {
        Point { x, y } => x + y,
    };
    print(sum);
    let point2 = Point { x: 10, y: 0 };
    let axis = match point2 {
        Point { y: 0, .. } => "on x axis",
        Point { .. } => "elsewhere",
    };
    print(axis);

    // Struct-variant destructuring.
    let shape = Shape::Rect { w: 6, h: 7 };
    let area = match shape {
        Shape::Rect { w, h } => w * h,
        Shape::Dot => 0,
    };
    print(area);

    // Tuple destructuring with a nested or-pattern.
    let pair = (8, 2);
    let picked = match pair {
        (a, 1 | 2) => a,
        (a, _) => a + 100,
    };
    print(picked);
    return 0;
}
`,
  },
  {
    id: "lazy-future",
    file: "lazy_future.nx",
    title: { en: "Lazy futures", ar: "Futures كسولة" },
    desc: {
      en: "lazy worker(21) starts only on await or spawn().",
      ar: "ما تشتغل إلا بـawait أو spawn().",
    },
    code: `module main;

// Lazy futures (v1.1): \`lazy worker(args)\` creates a \`Future<T>\`
// without starting the task. The body runs only when the future
// is awaited (\`await future\`) or explicitly started
// (\`future.spawn()\`, which returns the usual \`Task<T>\` handle).
// Arguments are evaluated when the future is created. Dropping a
// future that was never started cancels it by never running it;
// its captured arguments are dropped with it.
//
// Honest scope: this is a deferred task, not a Rust-style
// poll/state-machine future. There is no poll protocol, no
// combinators, and no nonblocking I/O reactor; once started, the
// body is an ordinary task. Calling an \`async fn\` directly is
// still eager (see async_await.nx) — \`lazy\` is how you opt in to
// deferring the start. \`Future<T>\` is a builtin type name, like
// \`Task<T>\` and \`Vector<T>\`.

async fn worker(x: i64) -> i64 {
    print("worker runs");
    return x * 2;
}

fn deferred(x: i64) -> Future<i64> {
    return lazy worker(x);
}

fn main() -> i32 {
    // Creation does not run the body: "created" prints first.
    let future = lazy worker(21);
    print("created");
    print(await future);

    // A future can be returned and stored like any owned value.
    let returned = deferred(10);
    print(await returned);

    // spawn() starts it now and hands back a Task handle.
    let started = lazy worker(5);
    let handle = started.spawn();
    print(await handle);

    // Futures in a collection, awaited in order.
    let futures: Vector<Future<i64>> = [lazy worker(1), lazy worker(2)];
    for pending in futures {
        print(await pending);
    }

    // Dropping an unstarted future never runs its body:
    // no "worker runs" between these two lines.
    {
        let dropped = lazy worker(99);
        print("dropping");
    }
    print("dropped");
    return 0;
}
`,
  },
];
