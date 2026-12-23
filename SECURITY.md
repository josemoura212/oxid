# Security

Report vulnerabilities privately through GitHub's **Security > Report a vulnerability** on the repository. Please do
not open a public issue with the details.

## Reporting a flaw

Say what an attacker needs to have (nothing, an account, a leaked token) and what they gain, with the request or the
steps that show it. The project is maintained on a best-effort basis, with no guaranteed response time.

Only the latest version of the main branch receives fixes.

Please test against your own copy: [Running it](README.md#running-it) brings all of it up. oxid.uk is a live service, so
no load tests, no scanners and no attempts on other people's accounts there.

## What counts as a flaw

- Reading or changing another account's links, click statistics, sessions or API tokens.
- Changing where an existing short link leads.
- Keeping access after the password was changed or every session was signed out.
- Learning whether an e-mail address has an account.
- A cheap request that costs enough to slow the service down for everyone else.

## What does not

- Opening a short link you were not given. Links are public: whoever has the code reaches the destination.
- A missing header or a visible version number, with nothing it lets an attacker do.

## Dependencies

CI runs [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) (advisories, licenses and sources) on every pull
request and once a week. Every build uses `--locked`, and the actions are pinned by commit.
