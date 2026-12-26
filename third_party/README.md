# Copies of other people's crates

`boa_ast`, `boa_engine`, `boa_gc` and `boa_parser` are version 0.22.0 of the script engine
[Boa](https://github.com/boa-dev/boa) (`Unlicense OR MIT`, by its authors), with mistakes of
that version put right. `docs/adr/070-a-corrected-copy-of-the-script-engine.md` says why they
are here, what is changed, how they get security updates, and when they go.

`regress` is version 0.12.0 of the library that Boa looks through texts with
(<https://github.com/ridiculousfish/regress>, `MIT OR Apache-2.0`), for the same reason and
under the same rules.

They are not ours: the rules for our own crates do not go for them, they are not formatted or
linted, and nothing is changed in them that a test in `crates/px-script/tests/engine.rs`
does not ask for.

The commit that added each of them holds it as it was published, without what does
not go into a build (`benches`, `tests`, their lock files). What is changed is everything
since:

```
git log --reverse --format=%H -- third_party/regress | head -1   # the first commit
git diff <that commit> -- third_party/regress
```
