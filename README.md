# rcc — a C compiler written on pure vibes

> ## WARNING: THIS IS FULL VIBECODE
>
> The author **has no idea how this code works**. Seriously. They just pressed
> "continue" a lot, and sometimes it even compiles.
>
> This project exists **FOR FUN ONLY / FOR THE LULZ**. Do not use it in
> production, do not compile the Linux kernel with it, do not use it to treat
> your cat. There are no guarantees whatsoever. If it breaks, that is a feature.

`rcc` is a tiny C compiler written in Rust for **x86-64 Linux**. It emits
AT&T assembly and assembles/links through the system `cc`.

## What it can do 

- integers, pointers, arrays, structs, unions, enums, typedefs;
- functions, recursion, function pointers, variadic calls;
- `if`, `for`, `while`, `do`, `switch`, `goto`, `break`, `continue`;
- preprocessor: `#include`, `#define`, `#if`/`#ifdef`/`#ifndef`/`#elif`/`#else`,
  `#undef`, `#pragma once`, `#error`, `#` (stringize), `##` (paste),
  `__VA_ARGS__`;
- global/local/static variables and initializers, string literals;
- flags `-o`, `-S`, `-c`, `-I`;
- built-in headers: `stdio.h`, `stdlib.h`, `string.h`, `stddef.h`,
  `stdint.h`, `stdbool.h`, `assert.h`, `ctype.h`, `limits.h`, `errno.h`,
  `time.h`, `unistd.h`, `sys/types.h`, `stdalign.h`, `stdnoreturn.h`,
  `iso646.h`.

## What it cannot do (and probably never will)

- `float` / `double`;
- `va_list`, `va_start`, `va_arg`;
- bit-fields;
- VLAs (variable-length arrays);
- designated initializers;
- struct/union by value in parameters and return values;
- literally anything else you suddenly need.

There are also **no tests** in this repository. It is vibecode. It compiled
once, and that is the whole quality assurance process.

## Building

You need **Rust** and **x86-64 Linux** with `cc` (gcc or clang). The compiler
targets the System V ABI and invokes `cc -no-pie`, so it works natively on
x86-64 Linux only.

### Linux (x86-64)

```bash
# Rust is easiest to install via rustup
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"

# toolchain / linker dependencies
sudo apt install build-essential              # Debian/Ubuntu
sudo pacman -S base-devel gcc                 # Arch
sudo dnf groupinstall "Development Tools"     # Fedora

# build
cd rcc
cargo build --release
```

The binary will be at `target/release/rcc`.

### Windows

Do not try to run it natively. Use **WSL2 + Ubuntu (x86-64)**:

```powershell
wsl --install -d Ubuntu
```

Inside WSL, follow the Linux instructions:

```bash
sudo apt update && sudo apt install -y build-essential curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
cargo build --release
```

### macOS

Native macOS is also painful. The codegen targets Linux x86-64, and the macOS
linker does not understand `-no-pie`. Options:

1. Use a Linux VM (UTM/Parallels/VMware) with x86-64 Ubuntu.
2. Use Docker with x86-64 Linux:

```bash
docker run --rm -it --platform linux/amd64 \
  -v "$PWD":/src -w /src ubuntu:24.04 bash
```

Inside the container:

```bash
apt update && apt install -y build-essential curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
cargo build --release
```

## Installation

Use it straight from the project directory:

```bash
./target/release/rcc hello.c -o hello
./hello
```

Or install it into `PATH`:

```bash
cargo install --path .
# or
install -m755 target/release/rcc "$HOME/.local/bin/rcc"
```

Make sure `$HOME/.local/bin` is in your `PATH`.

## Usage

```bash
# compile and link
rcc hello.c -o hello
./hello

# assembly only
rcc -S hello.c -o hello.s

# object file only
rcc -c hello.c -o hello.o

# add an include path for #include "..."
rcc -I ./include main.c -o app
```

`rcc` accepts **one** source file at a time. For multiple files, compile them
to object files and link with the system `cc`:

```bash
rcc -c a.c -o a.o
rcc -c b.c -o b.o
cc -no-pie a.o b.o -o app
./app
```

## Quick test

Create `hello.c`:

```c
#include <stdio.h>

int main(void) {
    printf("hello from rcc\n");
    return 0;
}
```

Compile and run:

```bash
cargo build --release
./target/release/rcc hello.c -o hello
./hello
```

Expected output:

```text
hello from rcc
```

To compare with GCC:

```bash
cc hello.c -o hello_gcc
./hello_gcc
```

## Project structure

```text
src/
  main.rs        — CLI, file loading, invoking cc
  lexer.rs       — tokenizer
  preprocess.rs  — preprocessor and built-in headers
  types.rs       — types, struct layout
  ast.rs         — AST
  parser.rs      — parser
  codegen.rs     — x86-64 assembly generation
```

## Disclaimer

This is an educational joke project. The author guarantees nothing. The code
may:

- crash;
- compile incorrectly;
- compile correctly by accident;
- contain traces of AI, coffee, and despair.

Do not use it in real projects. If you do, that is on you.

## License

**GNU General Public License v3.0 only** (`GPL-3.0-only`).
See [`LICENSE`](LICENSE) for the full text.

Even shitposts deserve copyleft.

## Copyright

Copyright (C) 2026 rcc author(s).

This project is distributed under GPLv3 with no warranty. See `LICENSE`.
