# Pipelines in Sparsh 2.0

The pipeline operator is `|`. External commands pass bytes through an OS pipe:

```sh
cat app.log | grep ERROR | wc -l
```

Spar values can flow through typed functions. Spar checks the function calls and their arguments. A command's byte output does not become a Spar value on its own. Use `from FORMAT` when the input format is known, and `to FORMAT` before sending a value to a command or file:

```spar
printf 'name,age\nAda,31\n' | from csv | to json
pwd | to json | cat
pwd | to json > current-directory.json
pwd | to json | from json
ls | select(fields: ["name"])
prompt profile list | to json | cat
```

For a typed stage, import its function first. For example, `use pkg std::data::{ where };` makes `where(...)` available after a decoder. The compiler reports a type error when stages cannot be connected. If a byte-producing command is followed by `to FORMAT`, the diagnostic identifies the stage and asks for `from FORMAT`. A value-producing function followed by an external command needs `to FORMAT`.

`|>` was the older value-pipeline spelling. Replace it with `|`; Sparsh reports a migration error for the old spelling in shell input. A quoted `|>` remains ordinary text.

External byte pipelines preserve binary data, including invalid UTF-8. The shell uses the rightmost nonzero stage status when a pipeline fails. Output redirection writes the encoded bytes, while structured values at an interactive terminal can use the table or value renderer. An unbounded producer stops when its downstream command exits; Ctrl+C cancels a running terminal pipeline and returns to the editor.
