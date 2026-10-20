# Taiwan Moodle Compatibility

moodle-mcp was built against Taiwanese university Moodles first, and the
project maintains something no other Moodle tooling has: a survey of all
158 higher-education institutions in Taiwan — which LMS each runs, exact
Moodle versions (via build-number fingerprinting), and whether the
mobile-app web-service channel is open. This page turns that into a
practical "will it work at my school?" answer.

The honest headline: **most schools work out of the box, and the failure
modes are knowable in advance.**

## Two Different Questions

"Web services available" and "`moodle-mcp auth` password login works" are
different signals, and confusing them wastes everyone's time:

| Signal                   | How it's observed                                     | What it proves                                            |
| ------------------------ | ----------------------------------------------------- | --------------------------------------------------------- |
| **WS available**         | `/login/token.php` answers `invalidlogin` (not error) | The mobile-app web-service channel is enabled on the site |
| **Password path viable** | `moodle-mcp auth` succeeds with school credentials    | Your account has a **local Moodle password**              |

`invalidlogin` cannot distinguish "wrong password" from "this account
authenticates only through SSO and has no local Moodle password" — the
table below keeps the two columns separate for exactly that reason.

## Verified Schools

Filled progressively as schools are tested against the live recipe below;
every row carries what was actually verified, not what a data sheet says.

| School                          | Site                  | WS available | Password path | SSO driver                    |
| ------------------------------- | --------------------- | ------------ | ------------- | ----------------------------- |
| NTNU 國立臺灣師範大學           | `moodle.ntnu.edu.tw`  | ✔ verified  | ✔ verified   | — (not needed)                |
| NTUST 國立臺灣科技大學          | `moodle.ntust.edu.tw` | ✔ verified  | ✘ pure OIDC   | ✔ built-in (`ssoam2` replay) |
| NYCU 國立陽明交通大學 (E3)      | —                     | ✔ verified  | ✔ verified   | — (not needed)                |
| NCKU 國立成功大學 (NCKU Moodle) | —                     | ✔ verified  | ✔ verified   | — (not needed)                |

What the verified statuses mean:

- **WS available ✔** — the site answers the mobile-app login endpoint; the
  web-service channel Moodle's official app uses is open.
- **Password path ✔** — username/password login through `moodle-mcp auth`
  succeeded against the live site. This is the ordinary case for schools
  whose browser login is a local Moodle form, and also for many
  SSO-federated schools that still keep a dual-track local password.
- **NTUST's ✘ is not a defect** — accounts live in an OIDC federation
  (`ssoam2`/IdentityServer) and have **no local Moodle password**; any
  password gets `invalidlogin`. moodle-mcp's answer is a first-class SSO
  driver that replays the school's own login chain over plain HTTP — no
  browser, no page scraping. This is a design decision, not a workaround:
  `src/sso/` holds one self-contained driver per school.

### Check Your Own School

```sh
moodle-mcp auth               # answer the prompts with school credentials
```

- Success → done; the credential is stored and both the MCP server and
  the CLI work.
- `invalidlogin` → either the password is wrong, or your school is an
  SSO-only house like NTUST. Retry once carefully; if it still fails,
  [file an SSO-driver request](https://github.com/G36maid/moodle-mcp/issues/new?template=sso_driver_request.yml)
  — that's how the next driver gets prioritized.
- A connection error / non-JSON response → the site may have web services
  off entirely; see [Security & Authentication](./security.md) for what
  to ask your administrator.

## Version Spread (Why 3.7 → 5.x Support Matters)

Taiwan's Moodles span **2.5 → 5.2** across the 100+ schools running
Moodle — a twenty-year version range live in production, including
release lines Moodle itself no longer supports. This is why moodle-mcp
treats 3.7 as its floor and absorbs response-shape differences per
version instead of targeting only current releases: at Taiwanese
universities, "just use the latest Moodle" is not a thing.

The full per-school matrix (site, exact version, evidence links) is being
filled in from the survey data as schools get live-verified — rows land
here only once someone actually ran against the site.

## SSO Driver Demand Map

Only NTUST ships a driver today. The largest known SSO-login populations
among Moodle schools, in maintainer-demand order:

- 政大 NCCU
- 成大 NCKU (browser login federated; local password dual-track confirmed
  working)
- 清大 NTHU eLearn
- 陽交 NYCU E3 (same dual-track situation as NCKU)

Vote with the
[+1 my school](https://github.com/G36maid/moodle-mcp/issues/new?template=sso_driver_request.yml)
template — the next driver is chosen by demand, not guesswork.

If your school's login is a local Moodle form (no portal redirect), it
needs no driver at all: `moodle-mcp auth` works today.

## Not Moodle?

Roughly a third of Taiwanese schools run other platforms: TronClass
(~33 schools), SunNet (~18), ee-class (~15). They expose no Moodle web
service, so moodle-mcp does not and will not talk to them — other LMS
platforms are out of scope until Moodle is won. Listed here only so
"not in the table" has an explanation.

## Method & Evidence

All data comes from public sources (login pages, version fingerprints in
public JS bundles, documented endpoints); nothing here required or used
credentials. Each verified row above reflects a live interaction run by a
human with their own account. Corrections welcome — open an issue or PR.
