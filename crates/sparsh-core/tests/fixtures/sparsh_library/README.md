# Sparsh library integration fixture

This fixture keeps the typed configuration integration test independent of a separate SparLibs checkout. It contains the 15 `sparsh/src` modules used by that test. The source was copied from the available legacy checkout on 2026-10-31, then migrated from quoted `import` declarations to `use mod self::...` or `use pkg ...` and from the `str` type to `string`. No library APIs were renamed.

The legacy checkout was not a Git repository, so no source revision could be recorded. Keep this fixture in sync with intentional language changes by updating its source and running `compiled_typed_config_loads_through_the_shell_parsers`. The test copies these files into a temporary project and compiles and executes the result; it does not load native extensions.
