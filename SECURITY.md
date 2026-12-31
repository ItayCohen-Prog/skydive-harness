# Reporting security issues

Report suspected vulnerabilities privately to the repository maintainer. Keep personal logs, screen recordings, voice data, tokens, account identifiers and unredacted traces out of issues and patches. Use synthetic reproductions.

## Skydive Harness

The trust boundary includes your account, application, policy, terminal and model adapter.
Use an isolated VM without personal credentials for untrusted tasks. A private
compositor alone provides no network or filesystem confinement. Treat the app's
labels and model output as untrusted. An allowed edit can run application logic.
Default live changes require one terminal approval per action and fail closed
without a reviewer. Use a trusted path for policies and trace output.

A live model receives accessible names and action history before you approve a
change. Files may contain sensitive tasks, proposed text and UI data. Keep them
out of support bundles. The harness omits password-role subtrees but cannot
recognize private data in arbitrary labels. Ctrl-C stops further decisions.
Verify the app directly if a call was in flight. Never use a replay as evidence
that a remote transaction succeeded.
