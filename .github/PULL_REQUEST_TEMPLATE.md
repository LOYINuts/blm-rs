## Summary

<!-- Briefly explain what this PR changes and why. -->

## Type of Change

- [ ] `feat`: New feature
- [ ] `fix`: Bug fix
- [ ] `refactor`: Code refactoring
- [ ] `docs`: Documentation or translation update
- [ ] `build` / `ci` / `chore`: Tooling, packaging, or maintenance

## Checklist

- [ ] Commit messages follow Conventional Commits (`<type>(<scope>): <summary>`)
- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --all-targets -- -D warnings` passes
- [ ] `cargo test` passes (including `test_builtin_locales_key_parity`)
- [ ] All new UI strings are added to both `locales/zh-CN.json` and `locales/en-US.json`
- [ ] No temporary scripts, caches (`blm-data/`), or build artifacts (`dist/`) are committed
