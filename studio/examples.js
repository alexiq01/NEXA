// NEXA Studio example gallery (Studio v0.4.0).
// Every program here runs on the current WASM engine except the one
// flagged `preview: true` (closures — v0.4 language preview, needs
// the updated engine; the card and the code header both say so).
// Browser-friendly: none of them read stdin or command-line
// arguments, so they run as-is in the WASM playground. The repo's
// interactive originals live in examples/ (calculator.nx and
// guessing_game.nx there read stdin/args).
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
    let doc = "{\\"name\\": \\"Daj\\", \\"age\\": 30, \\"admin\\": true}";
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
      en: "Anonymous functions |x| x + 1 with captures (v0.4).",
      ar: "دوال مجهولة |x| x + 1 مع الالتقاط (v0.4).",
    },
    code: `module main;

// Closures (v0.4): |x| x + 1, several parameters, and captures.

fn main() -> i32 {
    let inc = |x: i64| x + 1;
    print(inc(41));

    let add = |a: i64, b: i64| a + b;
    print(add(20, 22));

    let base: i64 = 100;
    let plus_base = |x: i64| x + base;
    print(plus_base(1));

    return 0;
}
`,
  },
];
