---
title: "Environment Variables"
document_id: "environment-variables-2026-12-21"
status: "living"
created: "2026-12-21T22:57:53Z"
last_updated: "2026-12-21T23:20:46Z"
version: "0.1.3"
engine_workspace_version: "2023.1.30"
wgpu_version: "29.0.0"
shader_backend_default: "naga"
winit_version: "0.29.15"
repo_commit: "2b2d9858bd591e546478e2ddc7890ba7be81c7b5"
owners: ["lambda-sh"]
reviewers: ["engine"]
tags: ["guide", "configuration", "environment", "logging", "rendering"]
---

# Environment Variables

## Overview

This catalog documents environment variables that Lambda's Rust crates
consult to configure library behavior, including test-only configuration
and APIs for application-defined environment settings. See
[Cargo Features](features.md) for compile-time feature selection.

The catalog covers Lambda-owned behavior. Cargo-provided build metadata,
shell script arguments, CI workflow variables, and environment configuration
handled within external dependencies belong to their respective systems.

## Table of Contents

- [Overview](#overview)
- [lambda-rs](#lambda-rs)
  - [Rendering and GPU Testing](#rendering-and-gpu-testing)
- [lambda-rs-platform](#lambda-rs-platform)
- [lambda-rs-args](#lambda-rs-args)
  - [Argument Parsing](#argument-parsing)
- [lambda-rs-logging](#lambda-rs-logging)
  - [Logging](#logging)
- [Changelog](#changelog)

## lambda-rs

The `lambda-rs` rendering, runtime, audio, physics, and input APIs currently
define no runtime environment settings of their own. The crate re-exports
the [logging API](#logging), so applications can opt in to log-level
configuration through `lambda::logging::env`.

### Rendering and GPU Testing

| Variable                     | Enabling values     | Default  | Purpose                                        |
| ---------------------------- | ------------------- | -------- | ---------------------------------------------- |
| `LAMBDA_REQUIRE_GPU_ADAPTER` | `1`, `true`, `TRUE` | Disabled | Require successful GPU initialization in tests |

The shared GPU test helpers read the variable when both the primary and
fallback GPU initialization attempts fail. An enabling value causes the
helper to panic with both error contexts. Every other value, including
`0` and unset, permits affected tests to return early.

The variable applies only to unit test builds. Build, coverage, and release
validation workflows set it to `1` on their GPU-test configurations.
See the [GPU test helpers](../crates/lambda-rs/src/render/gpu.rs).

```sh
LAMBDA_REQUIRE_GPU_ADAPTER=1 cargo test -p lambda-rs --lib
```

## lambda-rs-platform

The crate currently defines no environment variables for configuring its
behavior.

## lambda-rs-args

### Argument Parsing

| Variable pattern      | Accepted values          | Default when unset              | Purpose                            |
| --------------------- | ------------------------ | ------------------------------- | ---------------------------------- |
| `<PREFIX>_<ARGUMENT>` | Registered argument type | Config file or argument default | Supply application argument values |

`ArgumentParser::with_env_prefix(prefix)` enables environment defaults. The
default configuration has no prefix. When enabled, the parser reads
environment values for registered arguments that have no explicit
command-line value. It strips leading hyphens from the canonical argument
name, replaces remaining hyphens with underscores, and uppercases the
name. The supplied prefix retains its original case.

Values are parsed using the registered argument type. Unset, non-Unicode,
or invalid values are ignored. Precedence is command-line argument, valid
environment value, configuration file, then registered default, when present.
Normal required-argument and other validation rules still apply.

For example, a parser with prefix `APP` and arguments `--host` and `--port`
reads `APP_HOST` and `APP_PORT`. Any application can choose its own prefix
and registered argument names. No Cargo feature is required.
See the [argument parser](../crates/lambda-rs-args/src/lib.rs)
and its [environment example](../crates/lambda-rs-args/examples/env_config.rs).

```sh
APP_HOST=127.0.0.1 APP_PORT=5000 cargo run -p lambda-rs-args --example env_config
```

## lambda-rs-logging

### Logging

| Variable           | Accepted values                                               | Default when unset    | Purpose                             |
| ------------------ | ------------------------------------------------------------- | --------------------- | ----------------------------------- |
| `LAMBDA_LOG`       | `trace`, `debug`, `info`, `warn`, `warning`, `error`, `fatal` | Existing logger level | Override the minimum log level      |
| Caller-defined key | Same as `LAMBDA_LOG`                                          | Existing logger level | Use an application-specific log key |

Parsing ignores surrounding whitespace and letter case. Unset, empty,
non-Unicode, and unrecognized values leave the logger's existing level
intact. A newly initialized global logger defaults to `debug` with
`debug_assertions` and `info` otherwise.

The application reads `LAMBDA_LOG` by calling
`logging::env::init_global_from_env()` or
`logging::env::apply_env_level(&logger, None)`. Applications MAY supply a
different variable name through the second argument of `apply_env_level`.
Custom keys follow the same parsing rules. The implementation currently
supports a single level per value.

Ordinary logger initialization does not read the environment automatically.
Calling the global helper again applies a valid level to the existing
global logger. No Cargo feature is required.

See the [logging environment helpers](../crates/lambda-rs-logging/src/lib.rs).

```sh
LAMBDA_LOG=debug cargo run -p lambda-rs-logging --example 04_builder_env
```

## Changelog

- 0.1.3 (2026-12-21) — Remove maintenance instructions duplicated in the
  repository guidelines and documentation skills.
- 0.1.2 (2026-12-21) — Organize environment variables by owning crate and
  document settings in tables.
- 0.1.1 (2026-12-21) — Focus the catalog on Lambda crate configuration.
- 0.1.0 (2026-12-21) — Initial environment variable catalog.
