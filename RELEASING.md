# Releasing ParadoxCode

ParadoxCode releases the server and editor extension as one immutable version. The
[distribution manifest](editors/vscode/server-distribution.json) owns the five native targets,
archive layouts and size limits. GitHub publication promotes an already verified candidate;
it does not rebuild the server or VSIX. Licensed game files and local Vanilla output never
enter Actions or public releases. Marketplace publication follows GitHub promotion and requires
approval in GitHub Actions.

## Publisher and repository setup

- Keep the stable extension identity `paradoxcode.paradoxcode-vscode` and publisher `paradoxcode`.
- Keep immutable GitHub releases, secret scanning, push protection and the `main-protection`
  and `version-tags` rulesets enabled. `Conclusion` remains the required merge check;
  formal `v*` tags cannot be moved or deleted.
- Workflow changes require appropriate `workflow` permission. Check that capability before
  preparing process changes; normal publishing uses short-lived `GITHUB_TOKEN` permissions.
- Configure the `marketplace` GitHub Environment with required reviewers, a `main` branch rule,
  and administrator bypass disabled. Release dispatches and deployment approvals are recorded in
  Actions. While there is one maintainer, allow that maintainer to approve their own deployment.
- Under the existing `paradoxcode` publisher, create a
  [Trusted Publishing policy](https://code.visualstudio.com/api/working-with-extensions/publishing-extension#publish-with-github-actions-and-trusted-publishing)
  for owner `danxiaogu520`, repository `ParadoxCode`, workflow `release.yml` and Environment
  `marketplace`. The Marketplace job alone can request an OIDC token. The Environment needs zero
  stored secrets.
- Marketplace credentials expire after 15 minutes and are issued per publish attempt. To change
  the trusted workflow or Environment, revoke the old policy in the publisher dashboard and
  create a policy for the new binding before resuming publication. If a credential or workflow
  is compromised, revoke the affected policy immediately and review Marketplace and Actions
  history before restoring it.

## Prepare the reviewed source

1. Create a release-preparation PR. Update the workspace and extension version, the npm lockfile
   and both Rust lockfiles. External package versions are not rewritten as workspace versions.
2. Move the intended changes into a dated `CHANGELOG.md` section. That section becomes the
   release notes; the comparison baseline is the last publicly published stable Release,
   excluding unpublished tags and drafts.
3. Run the affected local groups from [CONTRIBUTING.md](CONTRIBUTING.md#validation). Run
   `cargo run --locked -p tools --no-default-features -- ci production-audit` before reserving
   a formal version. High-severity advisories fail; an unavailable audit endpoint is also a
   failure after bounded retries.
4. Run local Vanilla acceptance when semantics change. Keep game-derived output local and
   reduce defects to repository-owned fixtures.
5. Merge only after the reduced core `Conclusion` succeeds. Before preparing a release, dispatch
   Full CI on main and wait for **Full conclusion** to succeed:

   ```sh
   gh workflow run ci.yml --ref main
   ```

Full CI must test the exact main commit selected for the candidate. If main changes, validate the
newer commit or select the already validated exact SHA, subject to the control-definition match.
Full CI retains all quality jobs, an attempt-specific receipt and validated VSIX for 90 days.
Receipts bind source/tree, workflow/run, coverage and digest. Quick CI and validation-only branch
pushes cannot provide release authorization. Failed, cancelled, incomplete, forked, expired,
non-main or mismatched evidence is rejected. Skipped jobs are never sufficient. Rerun complete
manual Full CI if required artifacts are missing; receipts cannot borrow another attempt.

## Retiring the one-time settings migration

Keep the migration in the transition release. Once the upgrade window closes, users who
skipped that release or never opened a particular workspace need the
[manual mapping](editors/vscode/MIGRATION.md) for that scope. Keep that table available.

- Remove `editors/vscode/src/settingsMigration.ts`, its import and the awaited activation
  call in `src/extension.ts`. Remove the migration warning from both runtime locale bundles.
- Remove `editors/vscode/test/settingsMigration.mjs` and its entry in `crates/tools/src/editor.rs`.
  Update `editors/vscode/test/host.mjs` to seed `paradoxcode.server.path` and
  `paradoxcode.indexing.reindexIdleSeconds` directly and drop `paradoxcode.workspaceWideDiagnostics`.
  Keep the host assertions for the effective values.
- Update the upgrade notes in the user guide, then rerun the editor checks and host tests.
  Retiring the migration requires no edits to user profiles or shared workspace files.

## Build and seal a candidate

From the reviewed main workflow, dispatch:

```sh
gh workflow run release-candidate.yml --ref main -f source=main
```

`source` may also be an exact reviewed commit SHA reachable from main. The dispatch fixes the
source identity; a later main update cannot silently change the candidate. Candidate control
files must match the dispatched workflow.

The read-only candidate workflow:

1. Verifies main CI evidence, all workspace/extension/lockfile versions and version availability.
2. Performs a fresh production dependency audit before expensive platform builds.
3. Builds all five native release targets once, checks each binary version, LSP startup, embedded
   rules and diagnostics on owned input, then packages archives with checksums.
   To reproduce the distribution build locally, set `CARGO_PROFILE_RELEASE_DEBUG=0` and
   `CARGO_PROFILE_RELEASE_STRIP=debuginfo` for the server build only. The default local
   release profile keeps line tables for performance profiling.
   Lightweight `tools --no-default-features` packaging does not compile HIR/IDE
   or embed game rules a second time.
4. Downloads the original CI VSIX, verifies its producer and digest, and reuses those exact bytes.
5. Adds the verified native executable and target metadata to a copy of the CI package for
   each platform. The universal package stays unchanged. To reproduce a platform package locally,
   run `cargo run --locked -p tools --no-default-features -- ci platform-vsix --vsix BASE.vsix --directory SERVER_DIR --target RUST_TRIPLE`
   with the matching archive and checksum in SERVER_DIR. The result goes under `target/`.
6. Verifies the complete inventory, archive contracts, VSIX identity and release notes. Seals
   `candidate.json` with source/tree/policy, CI origin, producer run/attempt, sizes and SHA-256.
7. Runs **Offline VSIX** on all five native runners against that sealed artifact. Each job
   checks the package digest, installs the VSIX with the VS Code CLI in an empty profile and
   checks the running client's executable path, analyzer version, embedded rules and diagnostics.
   Provisioning downloads VS Code and test dependencies first. During installation and startup,
   the test directs HTTP(S) traffic to an unavailable local proxy and disables server downloads.
   Promotion requires the whole candidate run to succeed. If a test fails, rerun the entire
   candidate workflow so the artifact and all tests share the same attempt number.

To reproduce one job locally, extract the candidate artifact to `target/candidate`, install the
locked dependencies with `npm ci --prefix editors/vscode`, then run
`node editors/vscode/test/offline.mjs target/candidate win32-x64` with the native platform
name. On headless Linux, prefix the command with `xvfb-run -a`. Set `PDC_VSCODE_EXECUTABLE`
to a local VS Code executable to skip downloading the editor.

The sealed `release-candidate-ATTEMPT` Actions artifact retains the complete public payload
and notes for 90 days. No formal tag or GitHub Release is created during candidate preparation.
Failed candidates can be corrected without consuming a formal version number.

The bounded startup check uses `ci candidate-smoke --binary PATH` without linking analyzer
libraries. Public download and Marketplace installation are checked after those entry points exist.

## Promote the verified payload

After the entire candidate workflow succeeds, use its run ID:

```sh
gh workflow run release.yml --ref main -f candidate_run=RUN_ID
```

Promotion executes trusted main control code. It accepts only a successful current attempt
from the expected candidate workflow in this repository. Downloaded data is bounded, hashed,
flat and non-executable; it cannot change the control program.

Before any irreversible action, promotion rechecks candidate provenance, main ancestry, CI
origin, versions, control definitions, all file digests/layouts and a fresh dependency audit.
The audit uses the lockfile without installing packages or running lifecycle scripts, and
receives no publication credential.

It creates or resumes a draft under `candidate-RUN-ATTEMPT`, outside the formal `v*` namespace.
It uploads the unchanged verified files and compares uploaded names, sizes, GitHub digests,
source identity and notes. This staging draft is never publicly published. Promotion then refreshes
the current successful Full CI and candidate attempts for the exact source, and verifies the VSIX
bytes against its CI receipt, before reserving a formal tag. Invalidated evidence stops publication.

Do not rerun Full CI or candidate preparation during promotion. GitHub has no atomic check-and-tag
operation; this final refresh narrows that race but cannot eliminate it.

Only after every upload and verification succeeds does it create/push the annotated formal tag
for the exact candidate commit, then reassign the prepared draft to that tag and publish it as
immutable and latest. These are the final mutations. Tag pushes do not start builds or another
CI suite. Published releases, assets and formal tags are never replaced.

## Publish to Marketplace

After GitHub promotion succeeds, select **Review deployments** in that Actions run. Check the
version and immutable Release linked by the `marketplace` deployment, then approve it.
The Marketplace job checks all five platform VSIX digests against the promoted candidate
and uploads missing platforms with Trusted Publishing. The job succeeds once the public Marketplace
API confirms all five platforms for the exact stable version of `paradoxcode.paradoxcode-vscode`. Its summary records
the version, package digest, public listing and whether a package was uploaded. Public visibility
is checked for up to 15 minutes after upload; a successful upload is not proof that the version
is already visible.

## Recover interruptions

- For a failure before tag creation, correct the candidate source or retry transient infrastructure.
- For an interrupted staging upload, redispatch promotion with the same candidate run. Matching
  draft assets are preserved and only missing assets are uploaded. No formal tag has been reserved.
- For an interruption between formal tag creation and public publication, redispatch the same
  candidate. The tag must still point to its source; the complete draft is published without reupload.
- Mismatched draft source, notes or assets fail without replacement. A published staging draft is
  also refused; only a formal version may become public.
- A retry after successful publication verifies the identical immutable payload and returns success.
- For a corrupted draft, verify it is still unpublished, record the failed run and delete only that
  draft through normal maintainer recovery before retrying. Never delete or move a formal tag.
  Unused `candidate-RUN-ATTEMPT` references, if present, are temporary and may be cleaned up only
  after confirming they are unrelated to a public Release.
- Source or release metadata changes after a formal tag is reserved require a new patch version.
- Missing, expired or rerun-attempt-mismatched candidate evidence requires a new successful candidate;
  an existing formal tag can only be reused for its original exact source commit.
- For a Marketplace failure after GitHub publication, inspect the version in the publisher
  dashboard. Reruns of the Marketplace job verify visibility only, without uploading again.
  You can also start a fresh Release run with the same candidate and `marketplace_verify_only`
  checked. If the dashboard shows pending validation, wait for it to finish. Start a fresh upload
  only after confirming no publication was accepted or remains pending.
- For manual Marketplace recovery, repeat these steps for each missing platform VSIX and verify it against the
  immutable Release's recorded SHA-256. Substitute the intended version and run from the repository.

  ```sh
  tag=vX.Y.Z
  platform=win32-x64 # or linux-x64, linux-arm64, darwin-x64, darwin-arm64
  vsix="paradoxcode-vscode-${tag#v}-$platform.vsix"
  gh release download "$tag" --pattern "$vsix"
  digest=$(gh api "repos/danxiaogu520/ParadoxCode/releases/tags/$tag" --jq \
    "select(.immutable and (.draft | not) and (.prerelease | not)) | .assets[] | select(.name == \"$vsix\") | .digest")
  printf '%s  %s\n' "${digest#sha256:}" "$vsix" | sha256sum --check
  ```

  Once the checksum passes, upload the VSIX to the existing extension in the `paradoxcode` publisher dashboard,
  confirm the exact version is public, and record the Actions run and the manual upload outcome in
  the release acceptance record.

## Verify public delivery

1. Confirm the promotion job succeeded, the public Release is immutable and all sixteen assets
   match the sealed inventory: five server archives, five checksum files, five platform packages and the universal VSIX.
2. Download and verify the published files. From a separate VS Code profile with an empty server
   cache and no server on PATH, install the matching platform VSIX and check offline startup,
   completion and diagnostics. Test automatic download and checksum verification separately
   with the universal VSIX.
3. Confirm the Marketplace job verified the public version. Install that Marketplace version in
   another clean profile and repeat the delivery checks.
4. Record public links and verification outcomes in the release issue or local acceptance record.
   Keep licensed content, raw game reports and credentials out of public records.
