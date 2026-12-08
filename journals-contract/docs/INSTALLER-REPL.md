# Journals installer REPL / UI

There is **no new GUI**. The supported text surface is the installer CLI/REPL;
a host UI may render the same schema and call the same commands.

```text
$ journals_install.py repl --config <config>
journals-install> inspect
journals-install> verify
journals-install> quit
```

Mutating actions are deliberately CLI-only with explicit mode/owner/name and
`--approve-change`; the REPL does not accept an implicit repository change.
This keeps a UI/repl from turning a display action into publication.

Actual inspect/verify output is recorded in the parent receipt. The REPL was
not used for mutation, so no accidental data migration or push occurred.
