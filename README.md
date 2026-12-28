# Unask

> ⚠️ **AI-Generated Experiment**
>
> I haven't reviewed or understood the code or documents in this repo.

Unask compiles small, finite decision problems into decision trees. You
describe the questions available, the results you can accept, and what must
remain private. Unask finds a strategy that minimizes the **worst-case total
cost** of the questions asked. You can run it from the command line or use
it as a Rust library.

## Choose a spokesperson in one question

Three jurors vote yes or no. Can you pick someone who voted with the majority
without revealing which side won?

Ask whether Ada and Bo agree. If they agree, pick Ada. If they disagree, Cy
breaks the tie, so pick Cy. Flipping all three votes changes the winning side
but leaves the question, reply, and choice of spokesperson unchanged.

Here is the whole plan from [`examples/speaker.unask`](examples/speaker.unask).

```text
enum Juror { Ada, Bo, Cy }

plan speaker {
    hidden vote : Juror -> Bool
    let won = majority(vote)

    ask read(p: Juror) = vote(p)
    ask agree(p: Juror, q: Juror) = vote(p) == vote(q)

    shadow vote as (p => not vote(p))
    offer p : Juror when vote(p) == won
}
```

Each `ask` makes a question available. The compiler decides which ones to use.
Reading an individual vote would distinguish a ballot from its opposite,
violating `shadow`. The `offer` lets Unask choose any juror on the winning side.
Changing the last line to `return won` makes the plan impossible because the
result itself would reveal the winner.

## Quick start

Use a recent stable Rust toolchain with Cargo. From the repository root,
build the CLI and add it to the current shell's path.

```sh
cargo build
export PATH="$PWD/target/debug:$PATH"
unask run examples/speaker.unask 'vote=[true,false,true]' --trace
```

The votes follow the enum order of Ada, Bo, and Cy. Since Ada and Bo
disagree, the trace shows just one question before Unask picks Cy.

```text
ask agree(Ada, Bo) -> false
return Cy
cost 1
```

Try the opposite ballot, then inspect the full tree for all eight ballots.

```sh
unask run examples/speaker.unask 'vote=[false,true,false]' --trace
unask compile examples/speaker.unask
```

## How a plan works

A **world** is one possible assignment of hidden inputs and private draws
that satisfies the plan's `where` clauses. Each public reply rules out worlds
that would have answered differently. Unask can stop as soon as one result
works in every remaining world.

Inputs can be Booleans, bits, bounded integers, enums, tuples, records, or
finite functions. For example, `Juror -> Bool` assigns one vote to each juror.

| Declaration | Meaning |
| --- | --- |
| `hidden veto : 1..6` | Supply a private input from an inclusive finite range. |
| `draw heads : Bool` | Sample a private value once per run, or supply it to reproduce a run. |
| `where veto != 4` | Restrict the possible hidden inputs. A filter cannot depend on a draw. |
| `ask guide = extraIsBlue cost 2` | Define a public question and its price. The default cost is 1. |
| `invent cue(veto, heads) -> Bit` | Have the compiler find a reply table using only the listed inputs. |
| `keep veto at least 5` | Leave at least five distinct veto values possible initially and after every reply. |
| `shadow x as not x` | Require the same public transcript when the hidden Boolean `x` is flipped. |
| `return extra` | Require one exact result for each world. |
| `offer song : 1..6 when song != veto` | Accept any song that satisfies the condition. |

The privacy guarantees concern what an observer can infer from the public
transcript under the declared model. `keep` counts distinct values even if
some are more likely than others. A `shadow` transformation must preserve
valid worlds and undo itself when applied twice.

## Send a one-bit reply

In [`examples/encore.unask`](examples/encore.unask), a listener vetoes one of
six songs. The band must play a different song while leaving at least five
vetoes possible. Unask designs a one-bit message for the listener to send.

```sh
unask check examples/encore.unask
unask compile examples/encore.unask -o encore.json
printf '%s\n' '[3,true]' | unask send encore.json cue | unask run encore.json --interactive
```

`send` reads the veto and coin toss in the order declared by `cue(veto, heads)`.
It passes only the reply bit to `run --interactive`. The runner prints
prompts to stderr and the chosen song to stdout.

Why toss a coin? Each bit must rule out at least one veto so the band has a
safe song to play. Each must also leave five vetoes possible. The coin lets
the two sets overlap by allowing the same veto to produce either bit.

## Run and verify plans

- `check` reports the optimal cost and search counts. `compile` prints the
  tree. Add `--stats` for search counts or `-o FILE` to save a self-contained
  JSON certificate with the source, possible worlds, sender tables, and tree.
- `run` accepts source or a certificate. Supply hidden inputs as `name=value`
  pairs, or use `--world` with a JSON object, `@file`, or `-` for stdin.
  Use `--json` for a machine-readable public transcript. With `--interactive`,
  supply just the replies on stdin, one per line.
- `verify` replays every branch, checks the privacy promises and results, and
  recomputes the worst-case cost. `--source` requires an exact source match.
  `--optimal` repeats the search to rule out a cheaper tree.

```sh
unask verify encore.json --source examples/encore.unask --optimal
unask run encore.json veto=3 heads=true --json
```

The default entry plan is `main` if present, otherwise the last plan in the
file. Use `--plan` to select another.

## More examples

- [`cinema.unask`](examples/cinema.unask) asks the guide which card describes
  the extra scene, then reads only that card. The two questions cost 3 in
  total and leave the character's fate unknown.
- [`seats.unask`](examples/seats.unask) shows how privacy promises carry
  through plan calls. `onDiagonal` leaves two seats possible. `locate` would
  reveal the exact seat, so the second command below fails by design.

```sh
unask run examples/seats.unask --plan onDiagonal --world '{"s":{"row":0,"col":1}}'
unask check examples/seats.unask --plan locate
```

## Search limits

Unask enumerates finite domains and searches over decision trees and sender
tables. Keep domains small. The six vetoes and two coin outcomes in `encore`
give 12 worlds and 2¹² possible one-bit tables. Only 480 of the 4,096 tables work.

An **impossible** diagnostic means no strategy meets the plan's requirements.
**Unknown** means a resource limit stopped the search. The defaults are
65,536 worlds (`--max-worlds`), 1,048,576 sender table combinations
(`--max-tables`), and 1,000,000 search states (`--max-states`). Set
`--timeout-ms` to add a time limit for compilation or verification.

## Rust API

Use `Program::run` to simulate a complete world or `Program::session` to
answer questions one at a time. Save this as `examples/readme.rs` and run
`cargo run --example readme` from the repository root.

```rust
use unask::{Value, compile};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = std::fs::read_to_string("examples/speaker.unask")?;
    let program = compile(&source)?;
    let mut session = program.session();
    assert_eq!(session.question().unwrap().to_string(), "agree(Ada, Bo)");
    session.reply(&Value::Bool(false))?;
    assert_eq!(session.finish()?.result, Value::Symbol("Cy".into()));
    Ok(())
}
```

## Development

[`mise.toml`](mise.toml) pins Rust and `just`. Run `cargo test --locked --all-targets`
for the test suite. With `just` installed, `just check` also runs rustfmt and
Clippy, and `just demo` walks through all four examples.
