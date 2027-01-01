# دليل NEXA السريع بالعربي

> تريد تتعلم من الصفر خطوة خطوة؟ اقرأ
> [كتاب NEXA](book-ar.md) — كتاب ثنائي اللغة (عربي–إنكليزي)
> من تأليف Yassin T. Ibrahim، مخترع لغة NEXA.

أهلاً بيك! هذا دليل بداية سريع للغة **NEXA**: تنصيب، أول برنامج،
الأساسيات، وأهم الأوامر. كل مثال كود هنا برنامج كامل يشتغل على
الهدفين: الـVM (الافتراضي) والـnative (ملف تنفيذي حقيقي عبر LLVM).

## التنصيب

### لينكس وماك (أمر واحد)

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

### ويندوز (PowerShell)

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

### أندرويد (Termux)

ثبّت Termux من F-Droid (نسخة متجر Play قديمة)، وبعدها داخل Termux:

```sh
pkg update && pkg install curl
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

ملاحظة صادقة: ملف أندرويد الجاهز (`aarch64-linux-android`) يجي مع
الإصدار الجاي؛ إذا ما اشتغل الأمر الواحد بعد، ابنِ من المصدر (جوّه)
وهو يشتغل اليوم. ملفات لينكس الجاهزة ما تشتغل على أندرويد.

### من المصدر (أي نظام، وTermux أيضاً)

تحتاج Rust (من rustup) وGit. على Termux: `pkg install rust clang git`.

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac version
```

التشغيل على الـVM ما يحتاج شي إضافي؛ الترجمة native تحتاج `clang`
مثبّت على جهازك (على ويندوز أيضاً: الـruntime صار عنده shim خاص
بويندوز، بس بعد ما متجرّب على جهاز ويندوز حقيقي — إذا جرّبته واشتغل
أو خرب، بلّغنا).

## أول برنامج

```sh
nexac init hello
cd hello
nexac run
```

أو اكتب ملف `main.nx` بنفسك وشغّله مباشرة: `nexac run main.nx`.
كل ملف يبدي بـ`module main;` والدالة `main` ترجّع `i32` (كود الخروج).

```nexa
module main;

fn main() -> i32 {
    let a: i64 = 100;
    let b: i64 = 200;
    print("NEXA is running!");
    print(a + b);
    return 0;
}
```

يطلع:

```text
NEXA is running!
300
```

جرّب الهدف الثاني: `nexac run --target native main.nx` — نفس النتيجة،
بس يبني ملف تنفيذي حقيقي.

## المتغيرات والدوال

`let` ثابت ما يتغير، `var` يتغير، و`const` ثابت وقت الترجمة.
الأنواع تنكتب أو تُستنتج من القيمة.

```nexa
module main;

const LIMIT: i64 = 10;

fn double(n: i64) -> i64 {
    return n * 2;
}

fn main() -> i32 {
    let name: String = "Yassin";
    var score: i64 = 21;
    score += 1;
    print(name);
    print(double(score));
    if score > LIMIT {
        print("above the limit");
    } else {
        print("below the limit");
    }
    var i: i64 = 0;
    while i < 3 {
        print(i);
        i += 1;
    }
    return 0;
}
```

## الستركت والـmatch

```nexa
module main;

struct Point {
    x: i64,
    y: i64,
}

enum Shape {
    Circle(f64),
    Empty,
}

fn describe(shape: Shape) -> String {
    match shape {
        Circle(r) => "circle",
        Empty => "empty",
    }
}

fn main() -> i32 {
    let p = Point { x: 3, y: 4 };
    print(p.x + p.y);
    print(describe(Shape::Circle(2.5)));
    print(describe(Shape::Empty));
    return 0;
}
```

## المكتبة القياسية وOption

استورد بـ`use std::...;`. الأخطاء قيم (`Option`/`Result`) مو استثناءات:
`parse_int` يرجّع `Option<i64>`، وتتعامل وياه بـ`match`.

```nexa
module main;

use std::collections;
use std::core;
use std::io;
use std::math;
use std::strings;

fn main() -> i32 {
    let text: String = "  hello, NEXA  ";
    print(strings::trim(&text));
    print(strings::contains(&text, &"NEXA"));
    print(strings::replace(&"hello world", &"o", &"0"));
    match strings::parse_int(&"42") {
        Some(value) => print(value + 1),
        None => print("not a number"),
    }
    var names = collections::new_str();
    collections::push_str(&mut names, "bob");
    collections::push_str(&mut names, "ana");
    collections::sort_str(&mut names);
    print(strings::join(&names, &", "));
    print(math::min_i64(3, 7));
    print(math::sqrt(16.0));
    let maybe: Option<i64> = None;
    print(core::unwrap_or(maybe, 9));
    io::println(&"done");
    return 0;
}
```

أمثلة جاهزة أكبر: `examples/calculator.nx` (حاسبة)،
`examples/guessing_game.nx` (لعبة تخمين برقم سرّي ثابت حسب الـseed)،
`examples/word_count.nx` (عدّ أسطر وكلمات ملف).

## جديد في v0.3

- **دمج النصوص (interpolation):** `f"hello {name}"` — أي تعبير
  داخل `{...}` يتحوّل لنص مثل ما يطبعه `print` (نصوص، أرقام،
  `bool`، `char`). الأقواس الحرفية تنكتب `{{` و`}}`. بعده ماكو
  تنسيق مثل `{x:.2}`.
- **شرط بالـmatch (guard):** `Ok(v) if v > 100 => ...` — إذا الشرط
  غلط يكمل للفرع اللي بعده. الفرع المشروط ما ينحسب بتغطية
  الـmatch، والمتغيرات اللي يربطها لازم تكون أنواع تنسخ (أرقام
  مثلاً، مو `String`).
- **`?` لنشر الخطأ:** `strings::parse_int(text)?` يطلّع القيمة من
  `Option`/`Result` أو يرجّع الخطأ فوراً من الدالة. الدالة لازم
  ترجّع نفس النوع (`Option` ويه `Option`، و`Result` بنفس نوع
  الخطأ) وإلا خطأ `NX0223`.
- **مدى مخزّن:** `let r = 1..=4; for i in r` يمشي 1،2،3،4 —
  الشمول جزء من النوع (`RangeInclusive` غير `Range`).
- **`std::json`:** فحص وبناء وقراءة JSON (`validate`، `quote`،
  `get_string`، `get_int`، `encode_object_str`...). ماكو نوع `Json`
  متداخل بعد — التفاصيل بـ[stdlib.md](stdlib.md).
- **`std::http`:** عميل HTTP بسيط (`http::get(host, port, path)`)
  يرجّع `status` و`headers` و`body`. بس HTTP/1.0: ماكو TLS
  (https ما يشتغل) ولا تحويلات (redirects).
- **تلميحات إملاء:** إذا كتبت اسم غلط، المترجم يقترح الأقرب:
  `did you mean count?`.

```nexa
module main;

use std::json;
use std::strings;

fn total() -> Result<i64, String> {
    let a = strings::parse_int(&"10");
    let b = match a {
        Some(v) => v,
        None => {
            return Err("bad number");
        }
    };
    return Ok(b + 5);
}

fn add_one(text: &String) -> Option<i64> {
    let value = strings::parse_int(text)?;
    return Some(value + 1);
}

fn main() -> i32 {
    let name = "NEXA";
    let version: f64 = 0.3;
    print(f"hello {name}, version {version}");
    let r = 1..=4;
    var sum: i64 = 0;
    for i in r {
        sum += i;
    }
    print(f"sum = {sum}");
    match total() {
        Ok(v) if v > 100 => print("big"),
        Ok(v) => print(f"total = {v}"),
        Err(e) => print(e),
    }
    let text = "{\"lang\": \"NEXA\", \"version\": 3}";
    match json::get_string(&text, &"lang") {
        Some(lang) => print(lang),
        None => print("missing"),
    }
    match json::get_int(&text, &"version") {
        Some(v) => print(v),
        None => print("missing"),
    }
    print(json::is_valid(&text));
    match add_one(&"41") {
        Some(v) => print(v),
        None => print("bad"),
    }
    return 0;
}
```

يطلع (نفس النتيجة على الهدفين):

```text
hello NEXA, version 0.3
sum = 10
total = 15
NEXA
3
true
42
```

## المهام والقنوات (tasks)

`task fn` دالة تشتغل كمهمة، `spawn` يشغّلها، و`await` ينتظر نتيجتها.
على الـVM المهام تعاونية، وعلى native هي ثريدات نظام حقيقية.

```nexa
module main;

task fn worker(id: i64) -> i64 {
    return id * 14;
}

fn main() -> i32 {
    let a = spawn worker(1);
    let b = spawn worker(2);
    print(await a + await b);
    let ch: Channel<i64> = channel();
    print(ch.send(11));
    print(ch.recv());
    ch.close();
    return 0;
}
```

## عقود الموارد (resource)

تعلن حدود برنامجك بالكود نفسه، والـruntime يفرضها: مهلة زمنية
(timeout) على الهدفين، وذاكرة (على لينكس `setrlimit`، على ويندوز
job object). `cpu` إعلان توازي، ما ينثبّت على أنوية معينة.

```nexa
module main;

resource system {
    memory: 256 MiB;
    cpu: 2 cores;
    timeout: 10 seconds;
}

fn main() -> i32 {
    print(100 + 200);
    return 0;
}
```

## التجربة التفاعلية (REPL)

شغّل `nexa` بدون وسائط: تكتب تعبير ويطبع نتيجته، تعرّف دوال،
والإدخال متعدد الأسطر يكمل وحده إذا الأقواس ما انسدّت أو السطر
انتهى بعامل مثل `+`. الأوامر: `:help` و`:quit` و`:reset`.

```text
nexa> let x = 40;
nexa> x + 2
42
nexa> fn double(n: i64) -> i64 {
...>     return n * 2;
...> }
nexa> double(x)
80
```

## أوامر nexac المهمة

| الأمر | شنو يسوي |
|---|---|
| `nexac init <name>` | ينشئ مشروع جديد |
| `nexac run [file]` | يشغّل على الـVM؛ `--target native` للتنفيذي |
| `nexac run file.nx -- a b` | الوسائط بعد `--` توصل للبرنامج |
| `nexac build [--target vm\|native] [-o out]` | يبني bytecode أو تنفيذي |
| `nexac check [file]` | فحص أنواع وملكية بس، بدون تشغيل |
| `nexac test [dir]` | يشغّل اختبارات `tests/*.nx` |
| `nexac fmt [files]` | ينسّق الكود (`--check` للفحص بس) |
| `nexac target` | يشرح الفرق بين الهدفين بصراحة |
| `nexac version` | النسخة |
| `nexa` | الـREPL التفاعلي |

## أخطاء شائعة

كل خطأ عنده كود ثابت ومكان دقيق (ملف/سطر/عمود) وتلميح أحياناً:

- `NX0107` نسيت فاصلة منقوطة `;` بنهاية الجملة.
- `NX0201` اسم غير معرّف — راجع الإملاء (المترجم يقترح الأقرب
  بـ`did you mean ...?`) أو عرّفه قبل الاستخدام.
- `NX0204` نوع ما يطابق: أعلنت `i64` وأسندت `String` مثلاً.
- `NX0301` استخدمت قيمة بعد ما انتقلت ملكيتها (moved) — مرّرها
  بالمرجع `&value` أو انسخها. النصوص والمتجهات تنتقل، الأرقام تنسخ.
- `NX0501` شي بعده ما مدعوم على هذا الهدف (مثلاً مساواة ستركتات
  بـ`==`، أو FFI بستركت بالقيمة على ويندوز) — الرسالة تقول البديل.
- البرنامج يطبع `error[NX0701]` وينتهي بكود 124: تجاوز عقد الموارد
  (مهلة أو ذاكرة) اللي أنت أعلنته.

## جديد بـ0.4.0: الدوال المغلقة (Closures)

دالة صغيرة تكتبها بمكانها وتلتقط متغيرات من حولها:

```nexa
module main;
use std::collections;

fn main() -> i32 {
    let factor: i64 = 3;
    let triple = |x: i64| x * factor;
    print(triple(10));
    let values: Vector<i64> = [1, 2, 3, 4];
    let doubled = collections::map(&values, |x: &i64| *x * 2);
    print(doubled[2]);
    return 0;
}
```

الالتقاط بالقيمة: الأرقام تنسخ ويبقى الأصل صالحاً، والنصوص
والمتجهات **تنتقل** للدالة المغلقة فما يجوز استعمال الأصل بعدها
(`NX0301`). الدالة المغلقة قيمة عادية: تمرّرها وتخزّنها وترجعها،
ونوعها `fn(A) -> B`. الدوال العليا بالمكتبة: `map` و`fold`
و`for_each` و`any`/`all`، ونسخ مالكة `map_owned`/`filter_owned`.

`Vector<T>` صارت عامة لأي نوع عنصر، ويا قيود `T: Ord` للمقارنة
و`T: Eq` للمساواة، فتشتغل `core::min` و`collections::sort`
العامة على النصوص والأرقام وغيرها.

## جديد بـ0.4.0: أدوات ومكتبات

- `nexac lsp` — خادم لغة للمحررات (تشخيصات، hover، إكمال،
  انتقال للتعريف)، وإضافة VS Code بمجلد `editors/vscode/`.
- `std::crypto` — SHA-256 وHMAC-SHA-256 نقية بـNEXA.
- `std::base64` — ترميز/فك Base64 وHex.
- `std::datetime` — تاريخ ووقت UTC وتنسيق ISO-8601.
- NEXA Studio 0.4.0 — تيرمنال بأوامر، بحث واستبدال، وواجهة
  عربية تختارها أول ما تفتح الموقع.


## جديد بـ0.5.0: الـTraits

الـtrait يعرّف سلوكاً مشتركاً، وكل نوع ينفّذه بـ`impl`، والدوال
العامة تطلب الـtrait كقيد `T: Area`. الإرسال ثابت وقت الترجمة
(بدون vtable، ولا يوجد `dyn Trait` بعد):

```nexa
module main;

trait Area {
    fn area(self: &Self) -> i64;
}

struct Square { side: i64 }

impl Area for Square {
    fn area(self: &Self) -> i64 { return self.side * self.side; }
}

fn show<T: Area>(shape: &T) -> i64 {
    return shape.area();
}

fn main() -> i32 {
    let s = Square { side: 7 };
    print(show(&s));
    return 0;
}
```

يطبع `49` على الهدفين. القيود تجتمع بـ`+` مثل `T: Area + Named`.

## جديد بـ0.5.0: أدوات وتزامن

- تزامن منظّم: `ch.try_recv()` و`ch.recv_timeout(ms)` و
  `handle.await_timeout(ms)` (يلغي المهمة عند انتهاء المهلة)،
  ومجموعات مهام و`select2` بمكتبة `std::concurrency`. لا يوجد
  `async fn` — استعمل `task fn` ويا `spawn`/`await`.
- `nexac add <pkg>` — يضيف حزمة من فهرس NPMX محلي أو git،
  ويا تثبيت checksum بالـlockfile. ما أكو registry مستضاف بعد.
- `nexac debug` — مصحّح على الـVM: نقاط توقف و`step`/`next`
  وفحص المتغيرات من التيرمنال.
- NEXA Studio 0.5.0 — مشاريع متعددة الملفات تشتغل بالمتصفح،
  والأخطاء تنسب للملف والسطر الصحيحين.
- مساواة الـstructs والـenums والـvectors صارت تشتغل على الهدف
  native مثل الـVM بالضبط، و`const String` انصلح ربطها.

## وين تكمل؟

- المكتبة القياسية كاملة: [stdlib.md](stdlib.md)
- التنصيب بالتفصيل: [install.md](install.md)
- مواصفة اللغة: [../specs/language-spec-v1.md](../specs/language-spec-v1.md)
- أمثلة: `examples/` (stdlib، runtime، ffi، وحاسبة/لعبة/عدّاد كلمات)

## جديد بـ0.6.0: مكتبات وإصلاحات

- `std::regex` تعبيرات نمطية، `std::csv`، `std::xml` — أمثلة بـ`examples/stdlib/`.
- إصلاحات أمان LSP/NPMX/debugger وتشخيص variant غامض بالـStudio.

## جديد بـ0.7.0: ويب وتطبيقات وشبكات

- `std::web` سيرفر HTTP: routing وJSON وملفات ثابتة وWebSocket؛
  مثال `examples/web_app/` متحقق بـcurl على VM وnative.
- `nexac new <name> --template cli|web|android|desktop|apple`
  قوالب تطبيقات؛ كل قلب NEXA بيها يترجم، والهياكل تحتاج أدوات
  المنصة للبناء/التوقيع (Apple يحتاج Mac، غير متحقق).
- شبكات UDP وDNS ومهلات TCP، وواجهات `std::gui` محلية.
- عقد `cpu: N instructions` صار مفروضاً على الـVM لكل مهمة.

## جديد بـ1.0.0: كائنات الـtraits (`&dyn Trait`)

قبل، الـtrait كان إرسالاً ثابتاً بس. هسه تكدر تجمع أنواعاً
مختلفة بمجموعة وحدة عبر `&dyn Trait` (مؤشر سمين: بيانات +
vtable)، والإرسال يصير وقت التشغيل على الهدفين VM وnative:

```nexa
module main;

trait Shape {
    fn area(self: &Self) -> i64;
}

struct Square {
    side: i64,
}

struct Rect {
    w: i64,
    h: i64,
}

impl Shape for Square {
    fn area(self: &Self) -> i64 {
        return self.side * self.side;
    }
}

impl Shape for Rect {
    fn area(self: &Self) -> i64 {
        return self.w * self.h;
    }
}

fn main() -> i32 {
    let square = Square { side: 3 };
    let rect = Rect { w: 2, h: 5 };
    let shapes: Vector<&dyn Shape> = [&square, &rect];
    var total: i64 = 0;
    for shape in shapes {
        total += shape.area();
    }
    print(total);
    return 0;
}
```

يطبع `19` (متحقق VM وnative). أكو هم `&mut dyn Trait` لطرق
`&mut self`. بصراحة: ماكو `Box<dyn Trait>` بعد (اللغة ما بيها
نوع box)، فالكائنات مستعارة بس، و`dyn Trait` وحده بدون `&`
خطأ. الـtrait غير الآمن للكائنات (طرق عامة أو `Self` بالوسائط/
النتيجة) يطلع `NX0231`. مثال كامل: `examples/dyn_trait.nx`.

## جديد بـ1.0.0: `async fn` و`await`

```nexa
module main;

async fn double(x: i64) -> i64 {
    sleep_ms(1);
    return x * 2;
}

async fn quadruple(x: i64) -> i64 {
    let doubled = await double(x);
    return doubled * 2;
}

fn main() -> i32 {
    print(await double(21));
    print(await quadruple(10));
    return 0;
}
```

يطبع `42` وبعدين `40` (متحقق VM وnative). انتبه: `async fn`
**متحمسة (eager)** — النداء نفسه يبدي المهمة فوراً ويرجّع
مقبض `Task<T>`، و`await` يجمع النتيجة. مو future كسول مثل
Rust. الـ`await` المتداخل داخل async ثانية يشتغل، و`spawn`
على async fn نفس الشي. مثال: `examples/async_await.nx`.

والدوال المغلقة صارت تكدر تنادي نفسها (تكرارية) إذا كتبت
نوعها صراحة، على الهدفين:

```nexa
module main;

fn main() -> i32 {
    let fib: fn(i64) -> i64 = |n| {
        if n < 2 { return n; }
        return fib(n - 1) + fib(n - 2);
    };
    print(fib(15));
    return 0;
}
```

يطبع `610`. حدّ صريح: على الـVM دورة بيئة الدالة المغلقة
التكرارية ما تُسترجع ذاكرتها.

## جديد بـ1.0.0: HTTPS وويب متزامن

- `std::http` صار يحكي `https://` بشفافية: `http::get_url`
  ويا إعادة توجيه وفك chunked، و**تحقق حقيقي من الشهادات**
  (rustls وجذور WebPKI على الـVM، وOpenSSL النظام على native —
  لازم يكون موجوداً وقت التشغيل). أوضاع `tls_connect_insecure`
  و`tls_connect_ca` بـ`std::networking` للسيرفرات المحلية/
  الموقعة ذاتياً، صريحة بالاسم ومو افتراضية أبداً.
- `std::web`: سيرفر TLS بـ`web::serve_tls` (وWSS)، وتزامن
  بـ`web::serve_concurrent` (مصنع router ينادى مرة لكل عامل)،
  وkeep-alive بـHTTP/1.1، وبث WebSocket بـ`web::broadcast`
  يرسل لكل المتصلين.

هذا المقتطف متحقق من ترجمته (`nexac check`) — هو سيرفر فيبقى
يشتغل لحد ما توقفه:

```nexa
module main;

use std::http;
use std::web;

fn build_router() -> web::Router {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>hi</h1>"));
    web::websocket(&mut router, &"/ws", |message| {
        web::broadcast(message);
        return f"{message}";
    });
    return router;
}

fn fetch() -> Result<i64, String> {
    let response = http::get_url(&"https://example.com/")?;
    return Ok(response.status);
}

fn main() -> i32 {
    match web::serve_concurrent(8080, build_router, 4) {
        Ok(_) => {
            return 0;
        }
        Err(message) => {
            print(message);
            return 1;
        }
    }
}
```

ملاحظة تحقق صريحة: اختبار HTTPS إيجابي ضد CA عامة ما كدر
يشتغل ببيئة التطوير (البروكسي يعترض TLS)، فالتحقق مثبت
باختبارات رفض الشهادات الخاطئة ووضع CA-PEM ضد CA محلية.

## جديد بـ1.0.0: قاعدة بيانات وZIP وبيئة وعمليات

- `std::db` — SQLite: مدمجة بالـVM (rusqlite)، وعلى native
  تُحمّل `libsqlite3` النظام وقت التشغيل. الوسائط مربوطة
  (prepared) كنصوص TEXT، فما تكدر تحقن SQL أبداً.
- `std::zip` — NEXA نقية: كتابة stored، وقراءة stored وdeflate
  ويا فحص CRC، وحماية zip-slip عند الاستخراج. الكتابة بدون
  ضغط — حدّ صريح.
- `std::env` — وسائط البرنامج ومتغيرات البيئة والمجلد الحالي
  ونظام التشغيل/المعمارية.
- `std::process` — تشغيل برامج خارجية بمصفوفة argv **بدون
  shell**، فعلامات مثل `;` و`$(...)` بيانات خاملة مو أوامر.
- `std::test` — مساعدات تأكيد للاختبارات.

```nexa
module main;

use std::collections;
use std::db;
use std::env;
use std::process;
use std::zip;

fn main() -> i32 {
    print(env::os());
    match db::open(&":memory:") {
        Ok(database) => {
            match db::exec0(&database, &"CREATE TABLE t (name TEXT)") {
                Ok(_) => {}
                Err(message) => print(message),
            }
            var params: Vector<String> = ["sara"];
            match db::exec(&database, &"INSERT INTO t VALUES (?)", &params) {
                Ok(_) => {}
                Err(message) => print(message),
            }
            match db::query0(&database, &"SELECT name FROM t") {
                Ok(rows) => print(db::cell(&rows, 0, 0)),
                Err(message) => print(message),
            }
            db::close(&database);
        }
        Err(message) => print(message),
    }
    var archive = zip::new_archive();
    zip::add_text(&mut archive, &"hello.txt", &"hello\n");
    match zip::write_bytes(&archive) {
        Ok(bytes) => print(collections::len(&bytes)),
        Err(message) => print(message),
    }
    var argv: Vector<String> = ["echo", "from-process"];
    match process::run(&argv) {
        Ok(output) => print(output.stdout),
        Err(message) => print(message),
    }
    return 0;
}
```

على لينكس يطبع `linux` وبعدين `sara` وبعدين `122` (حجم
الأرشيف بالبايت) وبعدين `from-process` — متحقق على الـVM.

## جديد بـ1.0.0: أدوات ونشر

- `nexac fmt` — تنسيق يفهم dyn/async، ويا `--check` للـCI.
- `nexac test` — دوال `#[test]` ويا مساعدات تأكيد
  (`assert_eq_i64` وغيرها بدون استيراد)، و`#[should_panic]`
  للاختبارات اللي لازم تنهار، و`--filter` لتشغيل جزء بس:

```nexa
module main;

#[test]
fn adds() {
    assert_eq_i64(2 + 2, 4, &"addition");
}

#[test]
#[should_panic(expected = "boom")]
fn panics() {
    panic("boom");
}
```

  حطها بـ`tests/math_test.nx` وشغّل `nexac test` — الاثنان
  ينجحان (متحقق).

- `nexac doc --out-dir docs-out` — صفحة Markdown لكل وحدة من
  تعليقات `///`.
- NPMX: حلّال نسخ semver بالتراجع (backtracking)، و
  `nexac publish` و`nexac search` على فهرس محلي. نشر نفس
  الاسم+النسخة مرتين مرفوض `NX0912`. بعده ماكو registry
  مستضاف عام.
- NEXA Studio 1.0.0: لوحة مصحّح حقيقية (نقاط توقف، خطوة،
  متغيرات، مكدس نداءات؛ عربي وإنكليزي) وأمثلة dyn/async.
- وعد الاستقرار للإصدارات 1.x: [stability.md](stability.md).
  ملاحظات الإصدار الكاملة:
  [release-notes-v1.0.0.md](release-notes-v1.0.0.md).

## جديد في 1.1.0

- `Box<dyn Trait>` كائنات traits مملوكة (ترجع من دوال وتنحفظ
  بمجموعات)، وماكرو `macro_rules!`، وأنماط `|` (or-patterns)
  وتفكيك structs/tuples، وfutures كسولة:
  `let f = lazy worker(21);` ما تشتغل إلا بـ`await f`.
  أمثلة متحقق منها: `examples/box_dyn_trait.nx` و
  `examples/macros.nx` و`examples/patterns.nx` و
  `examples/lazy_future.nx`.
- سجل حزم مستضاف: سيرفر registry مكتوب بـNEXA
  (`examples/registry_server/`) ويا
  `nexac install <pkg> --registry <url>`؛ يحتاج حاوية
  (Docker) ومو Vercel — [registry-deploy.md](registry-deploy.md).
- مكتبات جديدة: `std::image` (PNG) و`std::audio` (WAV)
  و`std::mail` (SMTP، TLS ضمني فقط بدون STARTTLS).
- `nexac build apk` يبني APK موقّع debug بدون Gradle (يحتاج
  أدوات Android SDK)؛ الغلاف يحزم المصدر وواجهة ويب وبعده
  ما يشغّل VM على الجهاز.
- VM أسرع بحوالي الضعف (تحسين مفسر، مو JIT)، وتسرب ذاكرة
  إلغاء المهام native انصلح.
- ملاحظات الإصدار: [release-notes-v1.1.0.md](release-notes-v1.1.0.md).
