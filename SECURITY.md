# Security

Hasami opens media files and links and uses FFmpeg, libmpv, yt-dlp and gifski.
Please report unexpected file access, command execution or disclosure of private data
confidentially.

## Reporting a problem

If **Report a vulnerability** is available on the repository's
[Security tab](https://github.com/hanami117/hasami/security), use it to contact the
maintainer. If private reporting is unavailable, request a private reporting channel
without posting the details in an issue.

Include the Hasami version (`hasami --version`), operating system and steps to reproduce.
Use a generated sample where possible. Remove private names, paths, URLs and account
information from files, screenshots and logs.

## Supported versions

During development, fixes go into the current source tree. After the first release,
only the latest release will receive fixes.

The [third-party notices](THIRD_PARTY_NOTICES.md) list the tools used in packaged builds.
Keep system tools, including yt-dlp, up to date.
