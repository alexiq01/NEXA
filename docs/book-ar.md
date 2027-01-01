# كتاب NEXA — تعلّم لغة البرمجة NEXA من الصفر
# The NEXA Book — Learn the NEXA Programming Language from Zero

**تأليف: Yassin T. Ibrahim — مخترع لغة NEXA**
**By Yassin T. Ibrahim, inventor of the NEXA programming language**

كتاب بسيط للمبتدئين، بالعربي والإنكليزي. كل فصل: شرح عربي، كود،
نتيجة، ثم نفس الشرح بالإنكليزي. كل مقتطفات الكود بهذا الكتاب
مجرّبة فعلياً بمترجم NEXA على هدف الـVM (الفصول الأولى
بإصدار 0.6.0، والفصل 19 بإصدار 1.0.0)، ونتائجها مكتوبة
مثل ما طلعت بالضبط.

A simple beginner book in Arabic and English. Each chapter has the
Arabic explanation, code, output, then the same explanation in
English. Every code snippet in this book was actually run with the
NEXA compiler on the VM target (early chapters with 0.6.0,
chapter 19 with 1.0.0), and the outputs are shown exactly as
they printed.

## المحتويات / Contents

1. شنو NEXA وليش؟ / What is NEXA and why?
2. التثبيت / Installation
3. أول برنامج / Your first program
4. المتغيرات والأنواع / Variables and types
5. الشروط والحلقات / Conditions and loops
6. الدوال / Functions
7. النصوص وf-strings / Strings and f-strings
8. Vectors وmap/filter / Vectors and map/filter
9. structs وenums وmatch / Structs, enums and match
10. Result و`?` ومعالجة الأخطاء / Result, `?` and error handling
11. Closures / Closures
12. Generics وtraits / Generics and traits
13. المهام والقنوات / Tasks and channels
14. عقود الموارد / Resource contracts
15. الملفات وJSON وHTTP / Files, JSON and HTTP
16. مشروع عملي كامل / A complete practical project
17. الأدوات / The tools
18. الويب والتطبيقات والشبكات / Web, apps and networking
19. الإصدار الكامل 1.0.0 / v1.0.0 — the complete release
- ملحق: أوامر سريعة وأخطاء شائعة / Appendix: quick commands and common errors

---

## الفصل 1: شنو NEXA وليش؟ / Chapter 1: What is NEXA and why?

NEXA لغة برمجة أنظمة (systems language) مثل Rust وC++، مكتوبة
بـRust ومفتوحة المصدر برخصة Apache-2.0. برنامجك يشتغل بطريقتين:
على **آلة افتراضية (VM)** خاصة بيها، أو يتحول لملف تنفيذي
**native** سريع عبر LLVM. ويشتغل أيضاً بالمتصفح عبر WebAssembly
من خلال NEXA Studio.

شنو يميزها؟ **عقود الموارد**: تعلن بالكود نفسه شكد ذاكرة ووقت
يحتاج برنامجك، والـruntime يفرض هاي الحدود. وبيها ملكية واقتراض
(ownership/borrowing) مثل Rust حتى تمنع أخطاء الذاكرة، وأنواع
قوية ثابتة، ورسائل خطأ دقيقة بالملف والسطر والعمود.

شنو تقدر تبني بيها اليوم؟ أدوات سطر أوامر، خدمات خلفية وشبكات
(TCP/HTTP/JSON)، برامج متزامنة بمهام وقنوات، ومكتبات. بصراحة:
بعدها ما بيها واجهات رسومية ولا HTTPS ولا إطار عمل ويب — هي لغة
أنظمة وخدمات، وعمرها بعده صغير.

NEXA is a systems programming language, like Rust and C++, written
in Rust and open source under Apache-2.0. Your program runs two
ways: on its own **virtual machine (VM)**, or compiled to a fast
**native** executable through LLVM. It also runs in the browser via
WebAssembly through NEXA Studio.

What makes it special? **Resource contracts**: you declare in the
code itself how much memory and time your program may use, and the
runtime enforces those limits. It also has ownership and borrowing
like Rust to prevent memory bugs, strong static types, and precise
error messages with file, line and column.

What can you build today? Command-line tools, backend and network
services (TCP/HTTP/JSON), concurrent programs with tasks and
channels, and libraries. Honestly: it has no GUI, no HTTPS and no
web framework yet — it is a systems and services language, and it
is still young.

---

## الفصل 2: التثبيت / Chapter 2: Installation

أسهل طريقة بدون تثبيت أي شي: افتح **NEXA Studio** بالمتصفح:
<https://nexa-studio-tau.vercel.app> — اكتب الكود واضغط Run.

للتثبيت على جهازك:

**لينكس وماك وTermux (أمر واحد):**

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

على Termux (ثبّته من F-Droid، نسخة Play قديمة) شغّل قبلها
`pkg install curl`. المثبّت يكتشف Termux ويثبّت نسخة أندرويد.

**ويندوز (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

**من المصدر** (يحتاج Rust وGit؛ على Termux:
`pkg install rust clang git`):

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac version
```

التشغيل على الـVM ما يحتاج شي إضافي. الترجمة native تحتاج
`clang` مثبّت على جهازك.

The easiest way with nothing to install: open **NEXA Studio** in
your browser: <https://nexa-studio-tau.vercel.app> — write code and
press Run.

To install on your machine:

**Linux, macOS and Termux (one command):**

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

On Termux (install it from F-Droid; the Play Store build is old),
run `pkg install curl` first. The installer detects Termux and
installs the Android build.

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

**From source** (needs Rust and Git; on Termux:
`pkg install rust clang git`):

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac version
```

Running on the VM needs nothing extra. Native compilation needs
`clang` installed on your machine.

---

## الفصل 3: أول برنامج / Chapter 3: Your first program

أنشئ مشروع جديد وشغّله:

```sh
nexac init hello
cd hello
nexac run
```

أو اكتب ملف `main.nx` بنفسك. كل ملف يبدي بـ`module main;`
والدالة `main` هي نقطة البداية وترجّع `i32` (كود الخروج، صفر
يعني نجاح). `print` تطبع قيمة وسطر جديد.

```nexa
module main;
fn main() -> i32 {
    print("NEXA is running!");
    print(100 + 200);
    return 0;
}
```

النتيجة / Output:

```text
NEXA is running!
300
```

جرّب الهدف الثاني: `nexac run --target native main.nx` — نفس
النتيجة، بس يبني ملف تنفيذي حقيقي.

Create a new project and run it:

```sh
nexac init hello
cd hello
nexac run
```

Or write a `main.nx` file yourself. Every file starts with
`module main;` and the `main` function is the entry point; it
returns an `i32` exit code (zero means success). `print` prints a
value and a new line. Try the other target:
`nexac run --target native main.nx` — same output, but it builds a
real executable.

**تمرين / Exercise:** غيّر الأرقام واطبع اسمك وعمرك محسوباً من
سنة ميلادك. / Change the numbers and print your name and your age
computed from your birth year.

<details><summary>الحل / Answer</summary>

```nexa
module main;
fn main() -> i32 {
    let name = "Yassin";
    print(f"hello {name}");
    print(2026 - 2006);
    return 0;
}
```

```text
hello Yassin
20
```

</details>

---

## الفصل 4: المتغيرات والأنواع / Chapter 4: Variables and types

`let` متغير ثابت ما يتغير، `var` يتغير، و`const` ثابت وقت
الترجمة. النوع ينكتب بعد الاسم (`: i64`) أو يُستنتج من القيمة.
الأنواع الأساسية: `i64` عدد صحيح، `f64` عدد عشري، `bool`
صح/خطأ، `String` نص، و`char` حرف واحد.

```nexa
module main;
const LIMIT: i64 = 100;
fn main() -> i32 {
    let name: String = "Yassin";
    var score: i64 = 90;
    score += 5;
    let pi: f64 = 3.14;
    let ok: bool = true;
    print(name);
    print(score);
    print(pi);
    print(ok);
    print(LIMIT);
    return 0;
}
```

النتيجة / Output:

```text
Yassin
95
3.14
true
100
```

انتبه للقسمة: قسمة الأعداد الصحيحة ترجع عدد صحيح (`7 / 2 = 3`)
و`%` هو باقي القسمة. إذا تريد كسور استعمل `f64`.

```nexa
module main;
fn main() -> i32 {
    let a: i64 = 7;
    let b: i64 = 2;
    print(a + b);
    print(a / b);
    print(a % b);
    let x: f64 = 7.0;
    print(x / 2.0);
    print(a > b);
    return 0;
}
```

النتيجة / Output:

```text
9
3
1
3.5
true
```

`let` is an immutable variable, `var` can change, and `const` is a
compile-time constant. The type goes after the name (`: i64`) or is
inferred from the value. Basic types: `i64` integer, `f64` float,
`bool` true/false, `String` text, and `char` a single character.

Watch division: integer division returns an integer (`7 / 2 = 3`)
and `%` is the remainder. Use `f64` when you want fractions.

---

## الفصل 5: الشروط والحلقات / Chapter 5: Conditions and loops

`if` و`else if` و`else` للشروط. الشرط لازم يكون `bool`،
والأقواس `{ }` إجبارية.

```nexa
module main;
fn main() -> i32 {
    let score: i64 = 85;
    if score >= 90 {
        print("excellent");
    } else if score >= 50 {
        print("pass");
    } else {
        print("fail");
    }
    return 0;
}
```

النتيجة / Output:

```text
pass
```

الحلقات: `for` على مدى (`1..=5` يشمل الطرفين، `0..10` يستثني
الأخير)، و`while` طالما الشرط صحيح. `break` يطلع من الحلقة.

```nexa
module main;
fn main() -> i32 {
    var sum: i64 = 0;
    for i in 1..=5 {
        sum += i;
    }
    print(sum);
    var n: i64 = 3;
    while n > 0 {
        print(n);
        n -= 1;
    }
    for i in 0..10 {
        if i == 3 {
            break;
        }
        print(i);
    }
    return 0;
}
```

النتيجة / Output:

```text
15
3
2
1
0
1
2
```

`if`, `else if` and `else` are for conditions. The condition must
be a `bool`, and braces `{ }` are required.

Loops: `for` over a range (`1..=5` includes both ends, `0..10`
excludes the last), and `while` as long as the condition holds.
`break` leaves the loop.

**تمرين / Exercise:** اجمع الأعداد من 1 إلى 10 واطبع الناتج. /
Sum the numbers from 1 to 10 and print the result.

<details><summary>الحل / Answer</summary>

```nexa
module main;
fn main() -> i32 {
    var sum: i64 = 0;
    for i in 1..=10 {
        sum += i;
    }
    print(sum);
    return 0;
}
```

```text
55
```

</details>

---

## الفصل 6: الدوال / Chapter 6: Functions

الدالة تنعرّف بـ`fn`، الوسائط بأنواعها، ونوع الإرجاع بعد `->`.
النصوص تمرّر عادة بالمرجع `&String` حتى ما تنتقل ملكيتها،
وداخل الدالة `*name` يعني القيمة نفسها.

```nexa
module main;
fn square(n: i64) -> i64 {
    return n * n;
}
fn greet(name: &String) -> String {
    return "hello " + *name;
}
fn main() -> i32 {
    print(square(9));
    print(greet(&"Yassin"));
    return 0;
}
```

النتيجة / Output:

```text
81
hello Yassin
```

ملاحظة الملكية: الأرقام تنسخ عند التمرير، أما النصوص والمتجهات
فـ**تنتقل** إذا مرّرتها بالقيمة، وما يصير تستعمل الأصل بعدها
(خطأ `NX0301`). المرجع `&` يجنّبك هذا.

A function is defined with `fn`, typed parameters, and the return
type after `->`. Strings are usually passed by reference
`&String` so ownership does not move; inside the function `*name`
is the value itself.

Ownership note: numbers are copied when passed, but strings and
vectors **move** when passed by value, and the original cannot be
used afterwards (error `NX0301`). A reference `&` avoids that.

**تمرين / Exercise:** اكتب دالة `is_even` ترجّع `true` إذا العدد
زوجي. / Write an `is_even` function returning `true` for even
numbers.

<details><summary>الحل / Answer</summary>

```nexa
module main;
fn is_even(n: i64) -> bool {
    return n % 2 == 0;
}
fn main() -> i32 {
    print(is_even(10));
    print(is_even(7));
    return 0;
}
```

```text
true
false
```

</details>

---

## الفصل 7: النصوص وf-strings / Chapter 7: Strings and f-strings

أسهل طريقة تدمج قيم داخل نص هي **f-string**: حط `f` قبل
النص والتعبير داخل `{...}`. ومكتبة `std::strings` بيها دوال
جاهزة: قصّ الفراغات، أحرف كبيرة، بحث، طول، وغيرها. استوردها
بـ`use std::strings;`.

```nexa
module main;
use std::strings;
fn main() -> i32 {
    let name = "Yassin";
    let age: i64 = 20;
    print(f"hello {name}, age {age}");
    let text = "  NEXA lang  ";
    print(strings::trim(&text));
    print(strings::to_upper(&"nexa"));
    print(strings::contains(&"hello nexa", &"nexa"));
    print(strings::len(&"hello"));
    print("a" + "b" + "c");
    return 0;
}
```

النتيجة / Output:

```text
hello Yassin, age 20
NEXA lang
NEXA
true
5
abc
```

النصوص تنجمع بـ`+` أيضاً. الأقواس الحرفية داخل f-string تنكتب
`{{` و`}}`، وبعده ماكو تنسيق مثل `{x:.2}`.

The easiest way to put values inside text is an **f-string**: put
`f` before the string and the expression inside `{...}`. The
`std::strings` library has ready functions: trim spaces, uppercase,
search, length and more. Import it with `use std::strings;`.

Strings also join with `+`. Literal braces inside an f-string are
written `{{` and `}}`, and there is no format spec like `{x:.2}`
yet.

---

## الفصل 8: Vectors وmap/filter / Chapter 8: Vectors and map/filter

الـ`Vector<T>` قائمة تكبر وتصغر. تنكتب بين `[ ]`، والعناصر
توصلها بالفهرس `[0]` (أول عنصر فهرسه صفر). مكتبة
`std::collections` بيها إضافة وفرز وطول وغيرها.

```nexa
module main;
use std::collections;
fn main() -> i32 {
    var nums: Vector<i64> = [5, 2, 8, 1];
    collections::push(&mut nums, 9);
    collections::sort(&mut nums);
    print(collections::len(&nums));
    print(nums[0]);
    print(nums[4]);
    var total: i64 = 0;
    for n in &nums {
        total += n;
    }
    print(total);
    return 0;
}
```

النتيجة / Output:

```text
5
1
9
25
```

الدوال العليا تختصر الحلقات: `map` يحوّل كل عنصر، `filter_i64`
يختار اللي يحقق شرط، و`fold` يجمع الكل بقيمة وحدة. تمرّرلها
دالة صغيرة (closure، الفصل 11).

```nexa
module main;
use std::collections;
fn main() -> i32 {
    let nums: Vector<i64> = [1, 2, 3, 4, 5, 6];
    let doubled = collections::map(&nums, |x| *x * 2);
    print(doubled[3]);
    let evens = collections::filter_i64(&nums, |x| x % 2 == 0);
    print(collections::len(&evens));
    print(collections::fold(&nums, 0, |acc, x| acc + *x));
    return 0;
}
```

النتيجة / Output:

```text
8
3
21
```

A `Vector<T>` is a growable list. Write it with `[ ]` and reach
elements by index `[0]` (the first element is index zero). The
`std::collections` library has push, sort, length and more.

Higher-order functions replace loops: `map` transforms each
element, `filter_i64` keeps those matching a condition, and `fold`
combines everything into one value. You pass them a small function
(a closure, chapter 11).

**تمرين / Exercise:** أوجد أكبر رقم بقائمة باستعمال `fold`. /
Find the largest number in a list using `fold`.

<details><summary>الحل / Answer</summary>

```nexa
module main;
use std::collections;
fn main() -> i32 {
    let nums: Vector<i64> = [3, 9, 4, 7];
    print(collections::fold(&nums, 0, |acc, x| if *x > acc { *x } else { acc }));
    return 0;
}
```

```text
9
```

</details>

---

## الفصل 9: structs وenums وmatch / Chapter 9: Structs, enums and match

الـ`struct` يجمع بيانات مرتبطة بنوع واحد، و`impl` يضيفله دوال
(طرق). الطريقة تستلم `self: &Self`.

```nexa
module main;
struct Student {
    name: String,
    grade: i64,
}
impl Student {
    fn passed(self: &Self) -> bool {
        return self.grade >= 50;
    }
}
fn main() -> i32 {
    let s = Student { name: "Yassin", grade: 85 };
    print(&s.name);
    print(s.grade);
    print(s.passed());
    return 0;
}
```

النتيجة / Output:

```text
Yassin
85
true
```

الـ`enum` نوع قيمته وحدة من بدائل، وكل بديل ممكن يحمل بيانات.
`match` يفحص البدائل كلها — إذا نسيت واحد، المترجم ينبّهك.

```nexa
module main;
enum Shape {
    Circle(f64),
    Square(f64),
    Empty,
}
fn describe(shape: Shape) -> String {
    match shape {
        Circle(r) => f"circle {r}",
        Square(side) => f"square {side}",
        Empty => "empty",
    }
}
fn main() -> i32 {
    print(describe(Shape::Circle(2.5)));
    print(describe(Shape::Square(4.0)));
    print(describe(Shape::Empty));
    return 0;
}
```

النتيجة / Output:

```text
circle 2.5
square 4
empty
```

A `struct` groups related data into one type, and `impl` adds
methods to it. A method receives `self: &Self`.

An `enum` is a type whose value is one of several variants, and
each variant can carry data. `match` checks every variant — forget
one and the compiler warns you.

---

## الفصل 10: Result و`?` ومعالجة الأخطاء / Chapter 10: Result, `?` and error handling

بـNEXA الأخطاء **قيم** مو استثناءات. `Result<T, E>` إما
`Ok(قيمة)` أو `Err(خطأ)`، و`Option<T>` إما `Some(قيمة)` أو
`None` (ماكو قيمة). تتعامل وياهن بـ`match`.

عامل `?` يختصر: يطلّع القيمة إذا موجودة، أو يرجّع الخطأ فوراً
من الدالة. الدالة لازم ترجّع نفس النوع (`Option` ويا `Option`،
و`Result` بنفس نوع الخطأ) وإلا خطأ `NX0223`.

```nexa
module main;
use std::strings;
fn divide(a: i64, b: i64) -> Result<i64, String> {
    if b == 0 {
        return Err("division by zero");
    }
    return Ok(a / b);
}
fn add_one(text: &String) -> Option<i64> {
    let value = strings::parse_int(text)?;
    return Some(value + 1);
}
fn main() -> i32 {
    match divide(10, 2) {
        Ok(v) => print(v),
        Err(e) => print(e),
    }
    match divide(10, 0) {
        Ok(v) => print(v),
        Err(e) => print(e),
    }
    match add_one(&"41") {
        Some(v) => print(v),
        None => print("bad number"),
    }
    match add_one(&"abc") {
        Some(v) => print(v),
        None => print("bad number"),
    }
    return 0;
}
```

النتيجة / Output:

```text
5
division by zero
42
bad number
```

In NEXA errors are **values**, not exceptions. `Result<T, E>` is
either `Ok(value)` or `Err(error)`, and `Option<T>` is either
`Some(value)` or `None` (no value). Handle them with `match`.

The `?` operator is a shortcut: it unwraps the value if present,
or returns the error from the function immediately. The function
must return the same kind (`Option` with `Option`, `Result` with
the same error type) or you get error `NX0223`.

---

## الفصل 11: Closures / Chapter 11: Closures

الـclosure دالة صغيرة تكتبها بمكانها: `|x| x * 2`. تقدر
**تلتقط** متغيرات من حولها، وتمرّرها لدوال ثانية، وتخزّنها.
نوعها `fn(A) -> B`.

```nexa
module main;
fn apply(f: fn(i64) -> i64, x: i64) -> i64 {
    return f(x);
}
fn main() -> i32 {
    let factor: i64 = 3;
    let triple = |x: i64| x * factor;
    print(triple(10));
    print(apply(|x| x + 100, 5));
    var count: i64 = 0;
    let bump = || {
        count += 1;
        return count;
    };
    print(bump());
    print(bump());
    return 0;
}
```

النتيجة / Output:

```text
30
105
1
2
```

الالتقاط بالقيمة: الأرقام تنسخ ويبقى الأصل صالح، والنصوص
والمتجهات تنتقل للـclosure. متغير `var` ملتقط يحتفظ بحالته
بين الاستدعاءات مثل عدّاد `bump` فوق.

A closure is a small function written in place: `|x| x * 2`. It can
**capture** variables around it, be passed to other functions, and
be stored. Its type is `fn(A) -> B`.

Capture is by value: numbers are copied and the original stays
usable; strings and vectors move into the closure. A captured
`var` keeps its state between calls, like the `bump` counter
above.

---

## الفصل 12: Generics وtraits / Chapter 12: Generics and traits

الـgenerics تخليك تكتب كود يشتغل ويا أي نوع: `<T>` مكان النوع
الحقيقي، والمترجم يولّد نسخة لكل نوع تستعمله (monomorphization)
على الهدفين.

```nexa
module main;
fn identity<T>(value: T) -> T {
    return value;
}
struct Box<T> {
    value: T,
}
fn main() -> i32 {
    print(identity(10));
    print(identity("nexa"));
    let b = Box { value: 42 };
    print(b.value);
    return 0;
}
```

النتيجة / Output:

```text
10
nexa
42
```

الـ**trait** يعرّف سلوك مشترك: توقيعات دوال، وكل نوع ينفّذها
بـ`impl Trait for Type`. الدالة العامة تطلب الـtrait كقيد
`T: Area` وتقدر تنادي دواله. الإرسال ثابت وقت الترجمة، وماكو
`dyn Trait` بعد.

```nexa
module main;
trait Area {
    fn area(self: &Self) -> i64;
}
struct Square { side: i64 }
struct Rect { w: i64, h: i64 }
impl Area for Square {
    fn area(self: &Self) -> i64 { return self.side * self.side; }
}
impl Area for Rect {
    fn area(self: &Self) -> i64 { return self.w * self.h; }
}
fn show<T: Area>(shape: &T) -> i64 {
    return shape.area();
}
fn main() -> i32 {
    print(show(&Square { side: 5 }));
    print(show(&Rect { w: 3, h: 4 }));
    return 0;
}
```

النتيجة / Output:

```text
25
12
```

Generics let you write code that works with any type: `<T>` stands
for the real type, and the compiler generates a version for each
type you use (monomorphization) on both targets.

A **trait** defines shared behavior: method signatures that each
type implements with `impl Trait for Type`. A generic function asks
for the trait as a bound `T: Area` and can call its methods.
Dispatch is static at compile time; there is no `dyn Trait` yet.

---

## الفصل 13: المهام والقنوات / Chapter 13: Tasks and channels

`task fn` دالة تشتغل كمهمة مستقلة، `spawn` يشغّلها، و`await`
ينتظر نتيجتها. **القنوات** (`Channel<T>`) تمرّر قيم بين
المهام بأمان: `send` يرسل و`recv` يستلم.

```nexa
module main;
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
```

النتيجة / Output:

```text
42
60
```

على الـVM المهام تعاونية، وعلى native هي ثريدات نظام حقيقية —
نفس الكود ونفس النتيجة. أكو أيضاً `try_recv` و`recv_timeout`
ومجموعات مهام بمكتبة `std::concurrency`. ماكو `async fn` —
استعمل `task fn`.

A `task fn` runs as an independent task, `spawn` starts it, and
`await` waits for its result. **Channels** (`Channel<T>`) pass
values between tasks safely: `send` sends and `recv` receives.

On the VM tasks are cooperative; on native they are real OS
threads — same code, same result. There are also `try_recv`,
`recv_timeout` and task groups in `std::concurrency`. There is no
`async fn` — use `task fn`.

---

## الفصل 14: عقود الموارد / Chapter 14: Resource contracts

هاي ميزة NEXA الخاصة: تعلن حدود برنامجك بالكود، والـruntime
يفرضها فعلياً — مهلة زمنية على الهدفين، وذاكرة (على لينكس
`setrlimit`، على ويندوز job object). `cpu` إعلان توازي، ما
ينثبّت على أنوية معينة بعد.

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

النتيجة / Output:

```text
300
```

إذا تجاوز برنامجك العقد (مهلة أو ذاكرة)، يوقف بخطأ `NX0701`
وكود خروج 124 — بدل ما يعلّق أو ياكل ذاكرة الجهاز كله.

This is NEXA's special feature: declare your program's limits in
the code and the runtime actually enforces them — timeout on both
targets, memory (`setrlimit` on Linux, a job object on Windows).
`cpu` is a parallelism declaration, not pinned to cores yet.

If your program breaks the contract (timeout or memory), it stops
with error `NX0701` and exit code 124 — instead of hanging or
eating all the machine's memory.

---

## الفصل 15: الملفات وJSON وHTTP / Chapter 15: Files, JSON and HTTP

مكتبة `std::filesystem` تقرأ وتكتب ملفات، وترجّع `Result` —
استعمل `?` لنشر الخطأ مثل ما تعلمت بالفصل 10.

```nexa
module main;
use std::filesystem;
fn load() -> Result<String, String> {
    let content = filesystem::read_file(&"notes.txt")?;
    return Ok(content);
}
fn main() -> i32 {
    match filesystem::write_file(&"notes.txt", &"hello from NEXA") {
        Ok(_) => print("written"),
        Err(e) => print(e),
    }
    print(filesystem::exists(&"notes.txt"));
    match load() {
        Ok(content) => print(content),
        Err(e) => print(e),
    }
    return 0;
}
```

النتيجة / Output:

```text
written
true
hello from NEXA
```

مكتبة `std::json` تفحص وتقرأ JSON. `get_string` و`get_int`
يرجّعون `Option` لأن المفتاح ممكن ما موجود.

```nexa
module main;
use std::json;
fn main() -> i32 {
    let doc = "{\"name\": \"Yassin\", \"age\": 20}";
    print(json::is_valid(&doc));
    match json::get_string(&doc, &"name") {
        Some(name) => print(name),
        None => print("missing"),
    }
    match json::get_int(&doc, &"age") {
        Some(age) => print(age),
        None => print("missing"),
    }
    return 0;
}
```

النتيجة / Output:

```text
true
Yassin
20
```

مكتبة `std::http` عميل HTTP بسيط. المثال جوّه يطلب من سيرفر
محلي على المنفذ 8080 (شغّل أي سيرفر محلي أولاً، مثلاً
`python3 -m http.server 8080`). بصراحة: HTTP بس — ماكو HTTPS
(TLS) بعد، ولا تحويلات.

```nexa
module main;
use std::http;
fn main() -> i32 {
    match http::get(&"127.0.0.1", 8080, &"/") {
        Ok(resp) => {
            print(resp.status);
            print(&resp.body);
        }
        Err(e) => print(e),
    }
    return 0;
}
```

النتيجة ويا سيرفر محلي يرد `hello from server` / Output with a
local server replying `hello from server`:

```text
200
hello from server
```

The `std::filesystem` library reads and writes files and returns
`Result` — use `?` to propagate errors as in chapter 10.

The `std::json` library validates and reads JSON. `get_string` and
`get_int` return `Option` because the key might not exist.

The `std::http` library is a small HTTP client. The example above
requests a local server on port 8080 (start any local server first,
for example `python3 -m http.server 8080`). Honestly: HTTP only —
no HTTPS (TLS) yet, and no redirects.

---

## الفصل 16: مشروع عملي كامل / Chapter 16: A complete practical project

نجمع كل شي تعلمناه: struct، vector، حلقات، f-strings، وfold —
مدير مهام صغير بسطر الأوامر.

```nexa
module main;
use std::collections;
use std::strings;
struct Todo {
    title: String,
    done: bool,
}
fn show(tasks: &Vector<Todo>) {
    var i: i64 = 0;
    while i < collections::len(tasks) {
        let mark = if tasks[i].done { "[x]" } else { "[ ]" };
        print(f"{mark} {tasks[i].title}");
        i += 1;
    }
}
fn main() -> i32 {
    var tasks: Vector<Todo> = [
        Todo { title: "learn NEXA", done: true },
        Todo { title: "build a project", done: false },
        Todo { title: "share it", done: false },
    ];
    tasks[1].done = true;
    show(&tasks);
    let done_count = collections::fold(&tasks, 0, |acc, t| if t.done { acc + 1 } else { acc });
    print(f"done: {done_count}/{collections::len(&tasks)}");
    print(strings::to_upper(&"nexa tasks"));
    return 0;
}
```

النتيجة / Output:

```text
[x] learn NEXA
[x] build a project
[ ] share it
done: 2/3
NEXA TASKS
```

أفكار توسّع بيها المشروع بنفسك: احفظ المهام بملف
(`std::filesystem`، فصل 15)، اقرأ أوامر من المستخدم
(`std::io::read_line`)، أو صدّرها JSON (`std::json`).

We combine everything we learned: a struct, a vector, loops,
f-strings and fold — a small command-line task manager.

Ideas to extend it yourself: save tasks to a file
(`std::filesystem`, chapter 15), read commands from the user
(`std::io::read_line`), or export them as JSON (`std::json`).

---

## الفصل 17: الأدوات / Chapter 17: The tools

- **`nexac`** — المترجم: `init` مشروع جديد، `run` تشغيل،
  `check` فحص بس، `build` بناء، `fmt` تنسيق، `test` اختبارات،
  `bench` قياس سرعة، `doc` توثيق، `add` إضافة حزمة (NPMX)،
  `version` النسخة.
- **`nexa`** — تجربة تفاعلية (REPL): اكتب تعبير ويطبع نتيجته.
  الأوامر `:help` و`:quit` و`:reset`.
- **NEXA Studio** — بيئة تطوير بالمتصفح
  (<https://nexa-studio-tau.vercel.app>) وتطبيق أندرويد وبرنامج
  ويندوز: محرر Monaco، مشاريع متعددة الملفات، تشغيل حقيقي
  بـWebAssembly، وواجهة عربية.
- **`nexac lsp`** — خادم لغة للمحررات: تشخيصات، hover، إكمال،
  انتقال للتعريف. إضافة VS Code بمجلد `editors/vscode/`.
- **`nexac debug`** — مصحّح على الـVM: نقاط توقف `break`،
  `step`/`next`، وفحص المتغيرات من التيرمنال.
- **NPMX** — مدير الحزم: تبعيات مسارات وgit وفهرس محلي، ويا
  تثبيت checksum بالـlockfile. ماكو registry مستضاف بعد.

- **`nexac`** — the compiler: `init` new project, `run`, `check`
  only, `build`, `fmt` formatting, `test`, `bench` timing, `doc`,
  `add` a package (NPMX), `version`.
- **`nexa`** — the interactive REPL: type an expression and see
  its result. Commands: `:help`, `:quit`, `:reset`.
- **NEXA Studio** — an IDE in the browser
  (<https://nexa-studio-tau.vercel.app>) plus Android and Windows
  apps: Monaco editor, multi-file projects, real WebAssembly
  execution, and an Arabic UI.
- **`nexac lsp`** — a language server for editors: diagnostics,
  hover, completion, go-to-definition. The VS Code extension is in
  `editors/vscode/`.
- **`nexac debug`** — a VM debugger: `break` points, `step`/`next`,
  and inspecting variables from the terminal.
- **NPMX** — the package manager: path, git and local-index
  dependencies with checksum pinning in the lockfile. No hosted
  registry yet.

---

## ملحق: أوامر سريعة وأخطاء شائعة / Appendix: quick commands and common errors

| الأمر / Command | شنو يسوي / What it does |
|---|---|
| `nexac init <name>` | مشروع جديد / new project |
| `nexac run [file]` | تشغيل على الـVM / run on the VM |
| `nexac run --target native [file]` | تشغيل native / native run |
| `nexac run file.nx -- a b` | وسائط للبرنامج / program arguments |
| `nexac check [file]` | فحص أنواع وملكية بس / check only |
| `nexac build [--target vm\|native]` | بناء / build |
| `nexac fmt [files]` | تنسيق الكود / format code |
| `nexac test [dir]` | تشغيل الاختبارات / run tests |
| `nexac debug [file]` | مصحّح / debugger |
| `nexac lsp` | خادم لغة / language server |
| `nexac add <pkg>` | إضافة حزمة / add a package |
| `nexac version` | النسخة / version |
| `nexa` | تجربة تفاعلية / REPL |

أخطاء شائعة — كل خطأ عنده كود ثابت ومكان دقيق وتلميح أحياناً:

- `NX0107` نسيت فاصلة منقوطة `;`.
- `NX0201` اسم غير معرّف — راجع الإملاء، المترجم يقترح الأقرب
  (`did you mean ...?`).
- `NX0204` نوع ما يطابق: أعلنت `i64` وأسندت `String`.
- `NX0223` استعملت `?` بدالة ترجّع نوع مختلف.
- `NX0301` استعملت قيمة بعد ما انتقلت ملكيتها — مرّرها بالمرجع
  `&value`.
- `NX0501` شي بعده ما مدعوم على هذا الهدف — الرسالة تقول البديل.
- `NX0701` وكود خروج 124: تجاوزت عقد الموارد اللي أعلنته.

Common errors — every error has a stable code, an exact location
and sometimes a hint:

- `NX0107` you forgot a semicolon `;`.
- `NX0201` undefined name — check spelling; the compiler suggests
  the closest (`did you mean ...?`).
- `NX0204` type mismatch: declared `i64`, assigned `String`.
- `NX0223` you used `?` in a function returning a different kind.
- `NX0301` you used a value after its ownership moved — pass it by
  reference `&value`.
- `NX0501` something not supported on this target yet — the
  message says the alternative.
- `NX0701` with exit code 124: you broke your declared resource
  contract.

---

## الفصل 18: الويب والتطبيقات والشبكات (0.7.0)

هسه NEXA تبني مواقع وسيرفرات وتطبيقات. أنشئ مشروع ويب جاهز:

```sh
nexac new myapp --template web
cd myapp && nexac run
# افتح http://127.0.0.1:8080
```

والسيرفر نفسه كود NEXA بسيط — هذا المقتطف متحقق من ترجمته
(`nexac check`) وهو قلب قالب الويب:

```nexa
module main;

use std::io;
use std::web;

fn main() -> i32 {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>myapp</h1>"));
    web::get(&mut router, &"/users/:id", |req| {
        let id = web::param(req, &"id");
        return web::json(&f"{{\"id\":\"{id}\"}}");
    });
    io::println(&"listening on http://127.0.0.1:8080");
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
```

قوالب التطبيقات: `--template cli|web|android|desktop|apple`.
الأندرويد هيكل Kotlin/WebView، سطح المكتب Electron ويا
`std::gui`، وApple هيكل SwiftUI يحتاج Mac وXcode للبناء
والتوقيع (غير متحقق هنا). الشبكات: TCP وUDP وDNS وWebSocket
بـ`std::networking` و`std::web`. التفاصيل والحدود الصريحة:
[targets.md](targets.md).

## Chapter 18: Web, apps and networking (0.7.0)

NEXA now builds websites, servers and apps. Scaffold one with
`nexac new myapp --template web`, then `nexac run` and open
http://127.0.0.1:8080. The server is plain NEXA code (snippet
above, verified with `nexac check`). App templates:
`cli|web|android|desktop|apple` — Android is a Kotlin/WebView
shell, desktop is Electron + `std::gui`, Apple is a SwiftUI shell
that needs a Mac with Xcode to build/sign (unverified here).
Networking covers TCP, UDP, DNS and WebSocket. See
[targets.md](targets.md) for the honest platform matrix.


---

## الفصل 19: الإصدار الكامل 1.0.0

هذا هو الإصدار المستقر الأول من NEXA، تأليف Yassin
T. Ibrahim — مخترع لغة NEXA. كل مقتطفات هذا الفصل متحققة
بمترجم 1.0.0 (تشغيل فعلي على الـVM، وdyn وasync على native
هم). وعد الاستقرار: الكود اللي يشتغل على 1.0.0 يبقى يشتغل
على كل 1.x — التفاصيل بـ[stability.md](stability.md).

**كائنات الـtraits.** `&dyn Trait` و`&mut dyn Trait` مؤشرات
سمينة (بيانات + vtable) وإرسالها وقت التشغيل على الهدفين،
فتجمع أنواعاً مختلفة بمجموعة وحدة. ماكو `Box<dyn Trait>`
بعد — الكائنات مستعارة بس. الـtrait غير الآمن للكائنات
يطلع `NX0231`:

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

يطبع `19`.

**`async fn`.** النداء يبدي المهمة فوراً (eager) ويرجّع
`Task<T>`، و`await` يجمع النتيجة — ويا await متداخل:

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

يطبع `42` وبعدين `40`. مو future كسول — الشغل يبدي عند
النداء مثل `spawn`.

**دوال مغلقة تكرارية** ويا نوع `fn` مكتوب صراحة (تطبع
`610`)، وحدّها الصريح: دورة البيئة على الـVM ما تُسترجع:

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

**HTTPS وويب متزامن.** `std::http` يحكي `https://` بتحقق
حقيقي من الشهادات (rustls على الـVM، OpenSSL النظام على
native)، و`std::web` عنده TLS (`serve_tls` وWSS) وعمال
متزامنون (`serve_concurrent`) وkeep-alive وبث WebSocket
(`web::broadcast`). المقتطف متحقق بـ`nexac check`:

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

**مكتبات جديدة.** `std::db` (SQLite، وسائط مربوطة كنصوص،
بدون حقن SQL)، `std::zip` (كتابة stored وقراءة deflate
وحماية zip-slip)، `std::env`، `std::process` (argv بدون
shell)، `std::test`. هذا البرنامج على لينكس يطبع `linux`،
`sara`، `122`، `from-process` (متحقق على الـVM):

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

**أدوات.** `nexac fmt` يفهم dyn/async، `nexac test` ويا
`#[test]` و`#[should_panic]` و`--filter`، `nexac doc
--out-dir`، وحلّال semver بالتراجع ويا `nexac publish` و
`nexac search` على فهرس محلي (نشر مكرر = `NX0912`). Studio
1.0.0 عنده لوحة مصحّح حقيقية بالعربي والإنكليزي.

حدود صريحة تبقى: ماكو `Box<dyn>`، async متحمسة مو كسولة،
كتابة zip بدون ضغط، وسائط قاعدة البيانات نصوص، native يحتاج
OpenSSL و`libsqlite3` النظام، قالب Apple غير متحقق (يحتاج
Mac)، وويندوز متحقق بالـCI مو على جهاز حقيقي. الأرقام
الصريحة للأداء بـ[benchmarks.md](benchmarks.md) — بدون ادعاء
تفوق.

## Chapter 19: v1.0.0 — the complete release

This is NEXA's first stable release, by Yassin T. Ibrahim,
inventor of the NEXA programming language. Every snippet in
this chapter was verified with the 1.0.0 compiler (actually
run on the VM; dyn and async also on native). The stability
promise: code that works on 1.0.0 keeps working on every 1.x —
see [stability.md](stability.md).

- **Trait objects**: `&dyn Trait` / `&mut dyn Trait` are fat
  pointers (data + vtable) dispatched at runtime on both
  targets, so one collection holds different concrete types
  (snippet above prints `19`). No owned `Box<dyn Trait>` yet —
  borrowed only. Non-object-safe traits are `NX0231`.
- **`async fn`**: calling spawns eagerly and returns `Task<T>`;
  `await` collects, including nested await (prints `42`, then
  `40`). Not a lazy future — work starts at the call, like
  `spawn`.
- **Recursive closures** with the `fn` type written out
  (prints `610`); on the VM the environment cycle is not
  reclaimed — documented, not hidden.
- **HTTPS + concurrent web**: `std::http` speaks `https://`
  with real certificate verification (rustls/WebPKI on the VM,
  system OpenSSL natively), redirects and chunked decoding;
  `std::web` adds TLS (`serve_tls`, WSS), a concurrent worker
  pool (`serve_concurrent`), HTTP/1.1 keep-alive and WebSocket
  broadcast (`web::broadcast`). Snippet verified with
  `nexac check`. A public-CA positive test could not run in
  the dev sandbox (proxy); verification is proven by
  rejection tests and the CA-PEM mode.
- **New libraries**: `std::db` (SQLite, TEXT-bound prepared
  parameters, no SQL injection), `std::zip` (stored write,
  stored+deflate read, zip-slip protection), `std::env`,
  `std::process` (argv, no shell), `std::test`. The program
  above prints `linux`, `sara`, `122`, `from-process` on Linux.
- **Tooling**: dyn/async-aware `nexac fmt`; `nexac test` with
  `#[test]`, assertion helpers, `#[should_panic]`, `--filter`;
  `nexac doc --out-dir`; NPMX backtracking semver solver with
  `nexac publish` / `nexac search` on a local index (duplicate
  publish is `NX0912`); Studio 1.0.0 with a real replay-based
  debugger panel in English and Arabic.
- **Honest remaining limits**: no `Box<dyn>`, eager (not lazy)
  async, stored-only zip writing, TEXT-bound DB parameters,
  native OpenSSL/`libsqlite3` runtime dependencies, the Apple
  template unverified (needs a Mac/Xcode), Windows CI-verified
  rather than device-verified, Studio apps not device-tested.
  Performance numbers are published honestly in
  [benchmarks.md](benchmarks.md) with no superiority claimed.

### مرجع كامل / Complete reference

كل أوامر `nexac` / Every `nexac` command:

| الأمر / Command | شنو يسوي / What it does |
|---|---|
| `nexac init <name> [--path dir]` | مشروع جديد / scaffold a project |
| `nexac new <name> [--template cli\|web\|android\|desktop\|apple]` | تطبيق من قالب / scaffold an app template |
| `nexac check [file\|dir]` | فحص أنواع وملكية بس / type & ownership check only |
| `nexac build [--target vm\|native] [-o out] [file\|dir]` | بناء `.nxbc` أو تنفيذي / build bytecode or executable |
| `nexac run [--target vm\|native] [file\|dir] [-- args...]` | بناء وتشغيل / build and run |
| `nexac compile [--emit bytecode\|ir] [-o out] [file\|dir]` | بايت كود أو LLVM IR / emit bytecode or LLVM IR |
| `nexac test [--filter text] [dir]` | اختبارات `tests/*.nx` على الـVM / run `#[test]` tests |
| `nexac fmt [--check] [files\|dir]` | تنسيق المصدر / format sources |
| `nexac bench [--runs N] [file\|dir]` | قياس سرعة الـVM / time VM runs |
| `nexac debug [file\|dir] [-- args]` | مصحّح الـVM / VM debugger REPL |
| `nexac doc [-o out.md\|--out-dir dir] [file\|dir]` | توثيق Markdown من `///` / Markdown docs |
| `nexac add <pkg>[@constraint] [--index path]` | إضافة حزمة NPMX / add a registry package |
| `nexac publish [--index path] [--force] [--dry-run] [dir]` | نشر مكتبة بفهرس محلي / publish to a local index |
| `nexac search [query] [--index path]` | بحث بالفهرس المحلي / search the local index |
| `nexac update [dir]` | إعادة حل التبعيات وكتابة `nexa.lock` / re-resolve dependencies |
| `nexac tree [dir]` | شجرة التبعيات / dependency tree |
| `nexac target` | الأهداف وقدراتها / list targets and capabilities |
| `nexac lsp [--stdio]` | خادم لغة / language server |
| `nexac version` | النسخة / print the version |
| `nexa` | تجربة تفاعلية / interactive REPL |

كل وحدات المكتبة القياسية / Every standard-library module
(`use std::<name>;`):

| الوحدة / Module | شنو بيها / What it provides |
|---|---|
| `std::core` | أساسيات: min/max ومساعدات عامة / core helpers, generic min/max |
| `std::strings` | نصوص: تقسيم، بحث، تحويل / string split/search/parse |
| `std::collections` | `Vector<T>`: map/filter/fold/sort / vector higher-order helpers |
| `std::io` | طباعة وقراءة / print/read, program args |
| `std::filesystem` | ملفات ومجلدات / files and directories |
| `std::math` | رياضيات / math functions |
| `std::time` | وقت ونوم / time and `sleep_ms` |
| `std::concurrency` | مجموعات مهام وselect / task groups, `select2` |
| `std::networking` | TCP/UDP/DNS/TLS / sockets, DNS, TLS client+server |
| `std::json` | تحقق وترميز وقراءة JSON / validate/encode/read JSON |
| `std::http` | عميل HTTP/HTTPS / HTTP/HTTPS client |
| `std::web` | سيرفر ويب: routing/TLS/تزامن/WebSocket / web framework |
| `std::gui` | واجهة محلية بالمتصفح / localhost web UI |
| `std::crypto` | SHA-256/HMAC/SHA-1 / hashes and HMAC |
| `std::base64` | Base64 وHex / Base64 and hex |
| `std::datetime` | تاريخ ووقت UTC / UTC date/time, ISO-8601 |
| `std::regex` | تعبيرات نمطية / regular expressions (no backtracking blowup) |
| `std::csv` | CSV / CSV read/write |
| `std::xml` | XML / XML well-formedness and escaping |
| `std::db` | SQLite بوسائط مربوطة / SQLite with bound parameters |
| `std::zip` | أرشيف ZIP / ZIP write (stored) and read (stored+deflate) |
| `std::env` | بيئة ووسائط ونظام / args, env vars, cwd, OS/arch |
| `std::process` | عمليات خارجية بدون shell / child processes, argv, no shell |
| `std::test` | مساعدات تأكيد / assertion helpers |

تشخيصات جديدة بـ1.0.0 / Diagnostics added in 1.0.0:

| الكود / Code | معناه / Meaning |
|---|---|
| `NX0231` | trait غير آمن للكائنات أو استعمال `&dyn Trait` غلط / trait is not object-safe, or invalid `&dyn Trait` use |
| `NX0912` | رفض نشر: نسخة مكررة أو تبعية مسار أو مو مكتبة / publish refused: duplicate version, path dependency, or not a library |

البايت كود صار الإصدار 7 (`.nxbc` v7): أعد ترجمته من المصدر
عند الترقية، هو مو صيغة توزيع. Bytecode is format v7:
recompile `.nxbc` from source when upgrading; it is not a
distribution format. See [stability.md](stability.md).


## الفصل 20: إصدار 1.1.0

إصدار 1.1.0 (2026-12-30) متوافق ويا 1.0.0 ويضيف:

- **`Box<dyn Trait>`** كائنات مملوكة: تنشأ بالتحويل التلقائي
  وين ما يُتوقع النوع، وترجع من الدوال وتنحفظ بمجموعات.
  مثال كامل: `examples/box_dyn_trait.nx`.
- **ماكرو `macro_rules!`** تعريفي بأجزاء
  `expr/ty/ident/literal/block/tt` وتكرار واحد.
  مثال: `examples/macros.nx`.
- **أنماط أعمق**: `Ok(x) | Err(x)` وتفكيك
  `Point { x, y: 0, .. }` وtuples. مثال: `examples/patterns.nx`.
- **Futures كسولة**: `let f = lazy worker(21);` ما يشتغل الجسم
  إلا بـ`await f` أو `f.spawn()`؛ إسقاطها قبل التشغيل يلغيها.
  هي مهمة مؤجلة، مو poll future. مثال: `examples/lazy_future.nx`.
- **سجل NPMX مستضاف**: سيرفر مكتوب بـNEXA
  (`examples/registry_server/`) و
  `nexac install <pkg> --registry <url>` ويا checksums وتوثيق
  token؛ النشر يحتاج حاوية Docker ومو Vercel.
- **مكتبات**: `std::image` (PNG)، `std::audio` (WAV)،
  `std::mail` (SMTP، TLS ضمني فقط).
- **`nexac build apk`** APK موقّع debug بدون Gradle؛ الغلاف
  بعده ما يشغّل VM على الجهاز.
- **VM أسرع بحوالي الضعف** (تحسين مفسر: threaded code
  وsuperinstructions — مو JIT)، وتسرب ذاكرة إلغاء/ذعر المهام
  native انصلح. البايت كود صار v8: أعد ترجمة `.nxbc`.

## Chapter 20: v1.1.0

v1.1.0 (2026-12-30) is backward compatible with 1.0.0 and adds:

- **`Box<dyn Trait>`** owned trait objects, created by coercion
  wherever the type is expected; they can be returned and
  stored in collections. Full example:
  `examples/box_dyn_trait.nx`.
- **Declarative `macro_rules!`** with
  `expr/ty/ident/literal/block/tt` fragments and one repetition
  level. Example: `examples/macros.nx`.
- **Deeper patterns**: `Ok(x) | Err(x)`, struct destructuring
  `Point { x, y: 0, .. }`, tuples. Example:
  `examples/patterns.nx`.
- **Lazy futures**: `let f = lazy worker(21);` runs only on
  `await f` or `f.spawn()`; dropping unstarted cancels. A
  deferred task, not a poll future. Example:
  `examples/lazy_future.nx`.
- **Hosted NPMX registry**: server written in NEXA
  (`examples/registry_server/`) plus
  `nexac install <pkg> --registry <url>` with checksums and
  token auth; deploy on a Docker container host, not Vercel.
- **Stdlib**: `std::image` (PNG), `std::audio` (WAV),
  `std::mail` (SMTP, implicit TLS only).
- **`nexac build apk`**: debug-signed APK without Gradle; the
  shell does not yet execute the VM on-device.
- **~2x faster VM** (interpreter optimization: threaded code +
  superinstructions — not a JIT) and the native cancel/panic
  leak fix. Bytecode is v8: recompile `.nxbc` from source.


---

**وين تكمل؟ / Where next?**

- الدليل السريع بالعربي: [guide-ar.md](guide-ar.md)
- المكتبة القياسية كاملة: [stdlib.md](stdlib.md)
- التنصيب بالتفصيل: [install.md](install.md)
- أمثلة جاهزة: مجلد `examples/` بالمستودع
- المستودع: <https://github.com/alexiq01/NEXA>

*تأليف: Yassin T. Ibrahim — مخترع لغة NEXA.*
*By Yassin T. Ibrahim, inventor of the NEXA programming language.*
