# Reporting security problems

If a problem could expose a console, credentials, attached media or control of a target computer, please report it privately. In this repository’s **Security** tab, use **Report a vulnerability** when available. If that option is missing, open an issue asking for a private contact method and omit the details. See [GitHub’s private reporting guide](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability).

Include the kvmkit revision, hardware model or mock mode, relevant configuration choices, observed impact and steps to reproduce with invented data. Keep credentials, private keys, session data, raw device backups and real console contents out of the report.

The project is pre-release. Identify the exact source revision or built image when reporting a problem. See the [security design](docs/design/security-architecture.md) for the intended trust boundaries and the [boot contract](docs/internals/boot-rm1pe.md) for the limits of verification on the GL-RM1PE.
