# Taiwan Moodle Compatibility

Every claim on this page is a live probe run on 2026-10-20 against the
school endpoints themselves — login-page fingerprints, `lib/upgrade.txt`
version headers, and a no-credential `login/token.php` probe (the same one
`moodle-mcp auth` would make). The probe commands are printed below so
anyone can reproduce or dispute them. The sample frame is the 166 hosts
monitored by the public [Moodle Monitor Taiwan](https://moodle.mygo.tw/)
plus the hosts this repo already knows about.

## Two Different Questions

"Web services open" and "password login works" are different signals, and
confusing them wastes everyone's time:

| Signal                   | How it's observed                                        | What it proves                                |
| ------------------------ | -------------------------------------------------------- | --------------------------------------------- |
| **WS open**              | `/login/token.php` answers `invalidlogin` (not an error) | The mobile-app web-service channel is enabled |
| **Password path viable** | `moodle-mcp auth` succeeds with school credentials       | Your account has a **local Moodle password**  |

Both error shapes were observed live in this probe: NCKU answers
`invalidlogin` (WS open), while 中信科大 and 南華 answer
`enablewsdescription` (web services fully off). `invalidlogin` cannot
distinguish "wrong password" from "this account authenticates only through
SSO" — which is why the two columns below stay separate.

## What the Live Probe Found

Of 167 hosts probed: **42 answer `invalidlogin` (WS open)**, 6 answer
`enablewsdescription` (WS off), and the rest are unreachable from the
probe network, return custom non-standard responses, or are not Moodle
(TronClass and Canvas hosts among the monitored list).

Reference schools — every cell below was measured, not inherited:

| School                   | Site                    | Version (evidence)          | WS open                    | Login path                                              |
| ------------------------ | ----------------------- | --------------------------- | -------------------------- | ------------------------------------------------------- |
| NTNU 國立臺灣師範大學    | `moodle3.ntnu.edu.tw`   | 3.7 (upgrade.txt + build)   | ✔                         | local form; note the 5-tries lockout                    |
| NCKU 國立成功大學        | `moodle.ncku.edu.tw`    | 3.8 (upgrade.txt)           | ✔                         | local form                                              |
| NTHU 國立清華大學 eLearn | `elearn.nthu.edu.tw`    | —                           | ✔                         | local form                                              |
| NCCU 國立政治大學        | `moodle45.nccu.edu.tw`  | —                           | ✔                         | local form                                              |
| NYCU 國立陽明交通大學    | `e3p.nycu.edu.tw`       | —                           | ✔                         | local form (E3's token.php is patched; probe E3P)       |
| NTUST 國立臺灣科技大學   | `moodle2.ntust.edu.tw`  | —                           | blocked from probe network | **SSO-only**: login redirects to the school OIDC portal |
| 崑山科技大學             | `moodle.ksu.edu.tw`     | 5.2 (build `2026042001.07`) | ✔                         | local form                                              |
| 中正大學 TC4U            | `tc4u.ccu.edu.tw`       | 5.2 (build `2026042002`)    | ✔                         | local form                                              |
| 台北城市科技大學         | `newmoodle.tpcu.edu.tw` | 2.5 (upgrade.txt)           | custom                     | local form                                              |

"Local form" means the login page posts to Moodle's own
`/login/index.php` — the shape `moodle-mcp auth`'s password path uses.
Whether a specific account can use it depends on the school keeping a
local password; that is per-account fact you test by running `auth`.

NTUST is the one verified exception: its login page redirects to
`ssoam2.ntust.edu.tw` (IdentityServer, `client_id=moodle2_Id`), so
accounts have no local Moodle password. moodle-mcp ships a first-class
driver for it (`src/sso/ntust.rs`), replaying the school's own login chain
over plain HTTP — no browser, no page scraping.

### Check Your Own School

```sh
moodle-mcp auth               # answer the prompts with school credentials
```

- Success → done; the credential is stored and both the MCP server and
  the CLI work.
- `invalidlogin` after a careful retry → the account likely has no local
  password; [file an SSO-driver request](https://github.com/G36maid/moodle-mcp/issues/new?template=sso_driver_request.yml).
- A connection error or non-JSON response → web services may be off
  entirely; see [Security & Authentication](./security.md) for what to
  ask your administrator.

## Version Spread (Why 3.7 → 5.x Support Matters)

The probe caught Moodle **2.5 (台北城市) and 5.2 (崑山, 中正 TC4U) live in
production** — a twenty-year version range on Taiwanese campuses,
including release lines upstream no longer supports. NTNU — the repo's
primary test bed — measures 3.7, which is exactly why moodle-mcp treats
3.7 as its floor and absorbs per-version response differences instead of
targeting only current releases.

Version evidence has a strictness order: the app-download link's build
number is generated by core from `$CFG->version` (precise to the
revision); `lib/upgrade.txt` headers are site self-reports; theme-cached
links can lag. Rows above name which one they used.

## SSO Drivers

Only NTUST ships a driver today, and it is the only verified
no-local-password school so far. The schools often rumored to need
drivers — 政大, 成大, 清大, 陽交 — all measured WS-open **with local login
forms** above, so their password path should work; no driver is planned
until a real account proves otherwise. If `auth` fails for your SSO
school, the [+1 my school](https://github.com/G36maid/moodle-mcp/issues/new?template=sso_driver_request.yml)
template is the demand signal that picks the next driver.

## Not Moodle?

The monitored list contains 31 TronClass hosts (淡江 iClass, 亞洲, 中山,
彰師, …) and NTU's Canvas (COOL). They expose no Moodle web service, so
moodle-mcp does not and will not talk to them; other LMS platforms are
out of scope until Moodle is won. Listed only so "not in the table" has
an explanation.

## Method & Evidence

Reproduce any cell with:

```sh
curl -sL https://HOST/login/index.php | grep -o 'mobile?version=[0-9.]*'
curl -s https://HOST/lib/upgrade.txt | grep -m1 '^=== '
curl -s -X POST -d 'username=zzprobe&password=zzprobe&service=moodle_mobile_app' \
  https://HOST/login/token.php
```

The probe never sent real credentials; `zzprobe` only ever fails. Hosts
that timed out or blocked the probe network (NTUST, 國防大學, NTNU's
moodle4, others) are recorded as unverified — absence of evidence, not
evidence of absence. The raw probe log is retained by the maintainer;
rerun the commands above to audit this page.

## What's Next

- Try `moodle-mcp auth` against your school — see
  [Getting Started](./getting-started.md).
- What the server does with your token: [Security & Authentication](./security.md).
- Every tool available after login: [Tools](./tools.md).
