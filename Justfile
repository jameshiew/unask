set positional-arguments

default:
    @just --list

build:
    cargo build --locked

test:
    cargo test --locked --all-targets

fmt:
    cargo fmt --all

lint:
    cargo fmt --all -- --check
    cargo clippy --locked --all-targets -- -D warnings

check: lint test

compile +args:
    @cargo run --locked --quiet -- compile "$@"

run +args:
    @cargo run --locked --quiet -- run "$@"

send +args:
    @cargo run --locked --quiet -- send "$@"

verify +args:
    @cargo run --locked --quiet -- verify "$@"

demo:
    @just compile examples/speaker.unask
    @just run examples/speaker.unask 'vote=[true,false,true]' --trace
    @just compile examples/cinema.unask
    @just compile examples/encore.unask --stats
    @just compile examples/seats.unask
