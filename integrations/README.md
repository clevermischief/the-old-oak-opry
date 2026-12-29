# Integration versions

Open **Integrations → Integration versions** to see the set shipped with this build and each built-in integration's revision. When reporting a problem, include the Opry version, set number, integration name and revision. Leave account details, screenshots of signed-in pages and stream addresses out of public reports.

The set identifies a combination tested together. Each integration starts at revision 1 and advances independently. Revisions identify behavior, including the Rust reader or direct client that uses the definition. The source ID stays the same across fixes. A household's own integration file is outside the numbered set.

## Fixing a site change

1. Reproduce the change with a local fixture. Record which operation failed and show that the previous implementation fails the check.
2. Update the definition for changed labels or addresses. Changes to navigation, playback or protocol handling may also need Rust changes. Keep every unaffected integration at its existing revision.
3. Increase the affected revisions and `SET_REVISION` in `src/integrations.rs`. Copy the last released manifest in `sets/` to the new set number. Update the changed entries, including the SHA-256 of each definition's exact LF bytes. A reader-only fix advances the revision even when the definition's digest stays the same. Keep released manifests unchanged.
4. Run `cargo test --locked --offline published_set_matches`, the affected fixtures and the full release checks. Test existing installations for stable addresses, retained sign-in and successful sync. Record the set in the release notes.
5. Ship a patch build with matching trunk and browser versions. If a change fails, revert the affected behavior in a new revision or follow the release's documented rollback procedure with a matching backup.

For example, if one website renames a button after set 1 ships, set 2 can contain one integration at revision 2 and the rest at revision 1. A release that only changes unrelated Opry features keeps the same set.

Opry 0.1.0 embeds these definitions at build time. The manifest checks the contents during testing. It does not authorize runtime downloads or install code. Installing a household definition is a separate workflow.
