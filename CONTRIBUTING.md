# Contributing to indicatif

Before contributing, please consider the terms of the license (MIT).

## Submitting PRs

Before submitting a PR it would be good to discuss the change in an issue so as to avoid wasted work, also feel free to reach out on the Discord channel listed on the front page of the GitHub project. Please keep PRs focused on one issue at a time. While issues are not required for a PR to be accepted they are encouraged, especially for anything that would change behavior, change an API, or be a medium to large change.

When submitting PRs, please keep refactoring commits separate from functional change commits. Breaking up the PR into multiple commits such that a reviewer can follow the change improves the review experience, and will result in PRs getting merged more quickly. The codebase should remain functional at each commit, both to ensure that each commit can be reviewed as a self-contained unit, and to aid in bisecting and debugging in the future. When addressing review comments, please amend the relevant commit instead of adding a subsequent commit. We prefer to keep git history linear, so please rebase your PR branch when needed instead of adding a merge commit.

### Test policy

All PRs *must* pass all tests. [CI](.github/workflows/rust.yml) runs `cargo test`
with default features, `--no-default-features`, and `--all-features`. The
all-features run includes the `InMemoryTerm` rendering tests.

## AI/LLM policy

Use of generative AI/large language model tools in the process of producing
contributions is conditionally allowed, provided you follow these guidelines.

### You are responsible for your contributions

When you file an issue or a PR, you are responsible for its content, regardless
of whether and how you use AI-based tools in your process. Contributions to
this project are held to a high bar. We expect you to have reviewed any code
you submit in a PR, and we are unwilling to be the first reviewer of code
produced by other's AI tools. Unproductive issues or PRs may be closed at our
discretion.

### We want to communicate with you

When communicating with maintainers and other contributors, in issues, PRs, or
elsewhere, use your own words. PR descriptions should describe the rationale
for the code changes and/or your design decisions in your own words. Do not
copy and paste AI generated responses, especially when responding to a
question. It is important that you understand any issue you are reporting or
any PR you are submitting, so that we can discuss it with you in a productive
manner. We may hide overly verbose and nonsensical comments without notice.

Fully autonomous AI agents are not allowed to interact in this project's
discussion venues.

If you want to include AI output as context for your comment, please put it in
a block quote, then summarize it and describe its relevance in your own words.
If the output is overly long, only include the relevant parts in the block
quote.

### Translation

If you use AI tools to translate your comments to English, please review the
output to ensure the meaning of your comments is preserved. We recommend
including the original text in your native language in a block quote.

### AI antipatterns

Review AI-assisted contributions for the following shortcomings.

* Overly verbose, poorly written prose in discussion threads
* Unnecessary mentions of what test commands were run, and how many tests
  passed in each
* Misunderstanding of the severity of issues
* Code with overly verbose comments
* Comments about what the code used to do, or what the PR changes, not about
  what the code now does
* Ambiguously named variables and functions
* Addressing symptoms, rather than causes, of bugs
* Invented citations

#### Motivation of contributors

Small issues give new contributors a way to get familiar with the codebase.
We discourage using AI tools to address issues you have not encountered in
practice.

## Style guide

Run `cargo fmt --all` before submitting Rust changes. CI also runs
`cargo clippy --all-targets --all-features -- -D warnings`.

### Ordering

#### Top-down ordering within modules

Within a module, we prefer to order items top-down where practical. Putting the
public API near the top makes it easier to find.

This can be surprising to many engineers who are used to the bottom-up ordering
used in languages like Python, where items can have a run-time dependency on
other items defined in the same module.

Keep related `const` values together or place them near the code that uses them.

The `#[cfg(test)] mod tests {}` module goes on the very bottom, if present.
Other module definitions (like `mod foo { .. }`) can be ordered among other
items as it makes sense in the context of the items imported from them.
In `lib.rs`, group module declarations and crate-root re-exports separately.

Files that have substantial amounts of code inside inline modules should
probably avoid also having much code outside of these modules.

#### Ordering for a given type

For a given type, keep these items close together.

1. The type definition (`struct` or `enum`)
2. The inherent `impl` block
3. `impl` blocks for traits

A trait implementation may come before the inherent `impl` block, as `Debug`
does for `ProgressBar`.

#### Ordering associated functions within an inherent `impl` block

Here's a guide to how we like to order associated functions.

1. Constructors and builder methods near the top
2. Related public methods together
3. Private helpers near the methods that use them

Follow the ordering of related methods when adding to an existing type.

#### Attribute ordering

Put doc comments before attributes. Follow the surrounding code for the order
of derives.

```rust
/// A type available with the `in_memory` feature.
#[cfg(feature = "in_memory")]
#[derive(Debug, Clone)]
pub struct Foo;
```

### Functions

#### Consider avoiding short single-use functions

While single-use functions can make sense if the algorithm is sufficiently complex
that it warrants an explicit name and interface, using many short single-use
functions can make the code harder to follow, due to having to jump around in order
to gain an understanding of what's going on. When writing a single-use function,
consider whether it needs the dedicated interface, or if it could be inlined into
its caller instead.

#### Consider avoiding free-standing functions

If a function's semantics or implementation are strongly dependent on one of its
arguments, and the argument is defined in a type within the current crate,
prefer using a method on the type. Similarly, if a function is taking multiple
arguments that originate from the same common type in all call-sites it is
a strong candidate for becoming a method on the type.

#### Argument ordering

Follow related APIs when ordering arguments. For example, `MultiProgress::insert`
takes the index before the progress bar, like `Vec::insert`.

#### Use `impl` where possible

We prefer to use `impl ...` for arguments and return types when there's a single
use of the type. Generic type argument bounds add a level of indirection that's
harder to read in one pass. Use a named type parameter when the return type
needs to refer to it, as in `ProgressBar::wrap_iter`.

#### Type names in qualified function calls

Include the type when it makes the call clearer.

```rust
ProgressFinish::default()
```

`Default::default()` is often clear when the field supplies the type.

#### Validation

Where possible, avoid writing `validate` or `check` type functions that try to
check for error conditions based on the state of a populated object. Prefer
["parse, don't validate"](https://lexi-lambda.github.io/blog/2019/11/05/parse-don-t-validate/)
style and try to use the type system to make it impossible for invalid states to
be represented.

#### Error handling

We use `Result` types pervasively throughout the code to signal error cases.
Outside of unit/integration tests we prefer to avoid `unwrap()` and `expect()`
calls unless there is a clear invariant which can be locally validated by the
structure of the code. Add a comment when the invariant needs explanation.
Propagate errors through existing `Result` APIs where applicable, such as
`ProgressStyle::with_template` and `MultiProgress::clear`. Document intentional
panics in public APIs.

### Expressions

#### Avoid single-use bindings

We generally make full use of the expression-oriented nature of Rust. For
example, when using iterators we prefer to use `map` and other combinators
instead of `for`-loops when possible, and will often avoid variable bindings if
a variable is only used once. Naming variables takes cognitive efforts, and so
does tracking references to bindings in your mind. One metric we like to
minimize is the number of mutable bindings in a given scope.

Remember that the overall goal is to make the code easy to understand.
Combinators can help with this by eliding boilerplate (like replacing a
`None => None` arm with a `map()` call), but they can also make it harder to
understand the code. One example is that a combinator chain like
`.map().map_err()` might be harder to understand than a `match` statement
(since, in this case, both of the arms have a significant transformation).

#### Use early `return` and `continue` to reduce nesting

The typed nature of Rust can cause some code to end up at deeply indented
levels, which we call "rightward drift". This makes lines shorter, making the
code harder to read. To avoid this, try to `return` early for error cases, or
`continue` early in a loop to skip an iteration.

#### Hoist common expression returns

When writing a `match` or `if` expression that has arms that each share a return
type (e.g. `Ok(...)`), hoist the commonality outside the `match`. This helps
separate out the important differences and reduces code duplication.

```rust
// Incorrect:
match foo {
    1..10 => Ok(do_one_thing()),
    _ => Ok(do_another()),
}

// Correct:
Ok(match foo {
    1..10 => do_one_thing(),
    _ => do_another(),
})
```

#### Avoid `ref` in match patterns

When writing match expressions, prefer taking a reference on the
[scrutinee](https://doc.rust-lang.org/reference/expressions/match-expr.html)
of the `match` if all arms can borrow it. Use `ref` when only certain fields need
to be borrowed.

Since the addition of [binding
modes](https://rust-lang.github.io/rfcs/2005-match-ergonomics.html) for improved
match ergonomics, Rust often infers the intended borrow.

### Naming

#### Use concise names

We prefer concise names, especially for local variables, but prefer to
expand acronyms/abbreviations that are not very well known (e.g. prefer
`key_usage` instead of `ku`, `anonymous` instead of `anon`). Extremely common
short-forms like `url` are acceptable.

Avoid adding a suffix that repeats information already clear from the variable's
type. The precision/conciseness trade-off for variable names also depends on the
scope of the binding.

#### Avoid `get_` prefixes

Per the
[API guidelines](https://rust-lang.github.io/api-guidelines/naming.html#getter-names-follow-rust-convention-c-getter),
`get_` prefixes are discouraged for new getters. Follow existing naming when
extending a family of methods.

#### Enum variants

Order variants by their meaning. For example, `MultiProgressAlignment` lists
`Top` before `Bottom`, with the default variant first.

Choose variant names that describe the states or actions, such as
`ProgressFinish::AndClear`.

#### Don't elide generic lifetimes

We prefer not to elide lifetimes when naming types that are generic over
lifetimes. Always include a lifetime placeholder (e.g. `<'_>`) to avoid
confusion.

### Imports

Most Rust files group imports in this order.

1. `std` imports
2. Imports from external crates
3. Crate-internal imports

We believe that this makes it easier to see where a particular import comes from.

Group related imports and keep feature-specific or platform-specific imports
under the corresponding `#[cfg(...)]`.

```rust
use std::sync::{Arc, Mutex};
```

We prefer to reference types and traits by an imported symbol name instead of
using qualified references. Qualification paths generally add noise and are
unnecessary. The one exception to this is when the symbol name is overly
generic, or easily confused between different crates. In this case we prefer to
import the symbol name under an alias, or if the parent module name is short,
using a one-level qualified path. E.g. for a crate with a local `Error` type,
prefer to `import std::error::Error as StdError`.

### Exports

Follow the re-exports in [`lib.rs`](src/lib.rs) for crate-root APIs such as
`ProgressBar` and `MultiProgress`. Related types can live in a public module. For
example, `Template` and `TemplateError` are exposed through `indicatif::style`.

### Comments

Crate items should have descriptive doccomments on them. These are required for
any publicly exposed items.

Aim to wrap prose comments to 100 columns where practical.

In addition to the conventions above, all doccomments should conform to
[Appendix A of Rust RFC 1574][1574-A].

[1574-A]: https://rust-lang.github.io/rfcs/1574-more-api-documentation-conventions.html#appendix-a-full-conventions-text

### Misc

#### Numeric literals

Prefer a numeric base that fits with the domain of the value being used.
Use digit grouping to make larger numeric constants easy to read, e.g. use
`100_000_000` instead of `100000000`.

#### Avoid type aliases

We prefer to avoid type aliases as they obfuscate the underlying type and
don't provide additional type safety. Using the
[newtype idiom](https://doc.rust-lang.org/rust-by-example/generics/new_types.html)
is one alternative when an abstraction boundary is worth the added complexity.

#### Type exhaustiveness

Consider `#[non_exhaustive]` on new public enums or structs that are likely to
gain variants or fields. Changing an existing type to `#[non_exhaustive]` can
break downstream code that matches it exhaustively.

## Releases

indicatif tries to follow semantic versioning. Within a `0.x` series, keep patch
releases compatible. Call out breaking API changes in the PR.
