# Security Policy

## Supported versions

The newest release and the `main` branch receive security fixes. Older versions are not supported.

## Reporting a security problem

Do not open a public issue. Report it privately with GitHub's private vulnerability reporting for this repository (`Justcakenl/CakeFS`):

1. Open the repository on GitHub.
2. Go to the **Security** tab.
3. Click **Report a vulnerability**.
4. Fill in the form.

Please include:

- The version, from `cakefs --version`.
- What you did: the keys or command line options you used.
- What happened, and what you expected instead.
- A small test case that shows the problem, if you can share one safely.

## What is in scope

- The program deleting, moving, copying, renaming or overwriting something it should not.
- The program escaping the folder you chose.
- The program following symlinks.
- An unsafe update or install.

## What to expect

You get an answer and a fix as soon as possible. No time is promised.
