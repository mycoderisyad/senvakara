## Brand glyphs

A node on the Workflows canvas may show a small, single-colour glyph of the product it installs (ADR-039, WF-PROD-32). A glyph is bundled only when the brand's licence and its own brand guidelines were read one by one and clearly allow this use: monochrome, recoloured by the theme, small, inside a third-party tool, to identify the brand's own product. A brand that requires its official colours, forbids changes, needs written permission, or whose terms could not be read is not bundled; its node shows Senvakara's own icon. Senvakara's own icons (`apps/senvakara/ui/icons`, including `own/`) are original drawings.

### Bundled glyphs

None. Every node uses one of Senvakara's own icons. The mechanism (`brand:<slug>` in a manifest, the `BRANDS` table and a `#### brand:<slug>` entry here for each glyph) stays so a reviewed glyph can be added later.

### Candidates reviewed

Every brand of a bundled module that is a third-party product, as read on 2026-12-03. A sentence in quotation marks is copied from the page named in the guidelines column; "not found" means no brand or trademark page of the project could be found or read, so nothing permits the use.

| slug | product | source | licence | guidelines | sentence that decides | decision | checked |
|---|---|---|---|---|---|---|---|
| forgejo | Forgejo | https://codeberg.org/forgejo/meta/src/branch/readme/branding/logo/forgejo-monochrome.svg | CC-BY-SA-4.0 | https://codeberg.org/forgejo/meta/src/branch/readme/branding/README.md#logo | the branding page lists a monochrome version and the CC BY-SA 4.0 licence, and states no trademark owner or trademark policy | no: no trademark policy published; owner rule when in doubt | 2026-12-03 |
| docker | Docker | https://www.docker.com/company/newsroom/media-resources/ | not stated | https://www.docker.com/company/newsroom/media-resources/ | "Always use these color treatments exactly as provided."; "Do not use unapproved colors" | no: official colours only | 2026-12-03 |
| postgresql | PostgreSQL | https://wiki.postgresql.org/wiki/Logo | not stated | https://www.postgresql.org/about/policies/trademarks/ | "The marks should not be modified in any way without prior approval." | no: changes need approval | 2026-12-03 |
| mariadb | MariaDB | https://mariadb.com/about-us/logos/ | not stated | https://mariadb.com/about-us/logos/ | "Do not change the color of the MariaDB logo, only use the versions provided on this page." | no: colour must not change | 2026-12-03 |
| redis | Redis | https://redis.io/legal/trademark-policy/ | not stated | https://redis.io/legal/trademark-policy/ | "orchestration software for offering Redis Software in containers, is an example of “modified” Redis Software and does not entitle you to use the Trademarks"; nothing about recolouring (the brand site brand.redis.io could not be read) | no: not clearly permitted | 2026-12-03 |
| valkey | Valkey | not found | not found | https://www.linuxfoundation.org/legal/trademark-usage | Linux Foundation policy: "A logo should not be displayed with color variations"; Valkey's own page was not read | no: colour variations forbidden | 2026-12-03 |
| prometheus | Prometheus | not found | not found | https://www.linuxfoundation.org/legal/trademark-usage | Linux Foundation policy: "A logo should not be displayed with color variations"; the project's own page was not read | no: colour variations forbidden | 2026-12-03 |
| nginx | NGINX | https://www.nginx.com/press/ | not found | https://www.nginx.com/press/ | the page now lists F5 press releases and states no logo terms | no: terms could not be read | 2026-12-03 |
| caddy | Caddy | https://caddyserver.com | not found | not found | the project README says only "The name “Caddy” is trademarked."; no logo terms found | no: no guidelines found | 2026-12-03 |
| cloudflare | Cloudflare | https://www.cloudflare.com/logo/ | not stated | https://www.cloudflare.com/trademark/ | "Use of the Cloudflare logos (other than the use of Web Badges described below) requires our written permission."; "You may not modify Cloudflare trademarks" | no: written permission required | 2026-12-03 |
| tailscale | Tailscale | https://tailscale.com/press | not found | not found | the press page links a media kit and states no terms | no: terms could not be read | 2026-12-03 |
| wireguard | WireGuard | https://www.wireguard.com | not stated | https://www.wireguard.com/trademark-policy/ | "Please do not remove the trademark symbol, delete or obscure elements of the logo, reposition elements of the logo, alter the typeface, introduce alternative text, skew the proportional scale, or in any other way otherwise modify the WireGuard logo." | no: no modification | 2026-12-03 |
| nodejs | Node.js | https://nodejs.org/en/about/branding | not stated | https://trademark-policy.openjsf.org/ | "A logo must not be displayed with color variations, or with other elements superimposed on top of the logo." | no: colour variations forbidden | 2026-12-03 |
| python | Python | https://www.python.org/community/logos/ | not stated | https://www.python.org/psf/trademarks/ | "Logos that simply change the colors or fonts require permission from the PSF Trademarks Committee." | no: recolouring needs permission | 2026-12-03 |
| go | Go | https://go.dev/brand | not stated | https://go.dev/brand | "Do not use the Go Logo or Go as a stylized form without permission." | no: logo needs permission | 2026-12-03 |
| n8n | n8n | https://guidelines.n8n.design/logo | not stated | https://guidelines.n8n.design/logo | the page offers the symbol in pink, black and white only and says where to use it ("favicons, app icons, stickers, and merchandise"); it does not allow recolouring or third-party use | no: not clearly permitted | 2026-12-03 |
| github | GitHub | https://github.com/logos | not stated | https://github.com/logos | "Do not modify the permitted GitHub logos, including changing the color, dimensions, or combining with other words or design elements."; "Do not use GitHub trademarks, logos, or artwork without GitHub’s prior written permission." | no: colour must not change | 2026-12-03 |
| flutter | Flutter | https://flutter.dev/brand | not stated | https://flutter.dev/brand | "Do not alter or use the Flutter mark in a way that may be confusing or misleading"; the standard lockup "should never be used in-product" | no: no alteration | 2026-12-03 |
| grafana | Grafana | https://grafana.com | not found | https://grafana.com/legal/trademark-guidelines/ | the page could not be read (the request returned no text) | no: terms could not be read | 2026-12-03 |
| umami | Umami | https://github.com/umami-software/umami | MIT (code) | not found | no brand or logo guidelines found; the MIT licence covers the repository, and the repository README names none for the logo | no: no guidelines found | 2026-12-03 |
| uptime-kuma | Uptime Kuma | https://github.com/louislam/uptime-kuma | not found | not found | no brand or logo guidelines found | no: no guidelines found | 2026-12-03 |
| vaultwarden | Vaultwarden | https://github.com/dani-garcia/vaultwarden | not found | not found | no brand or logo guidelines found | no: no guidelines found | 2026-12-03 |
| meilisearch | Meilisearch | https://github.com/meilisearch/meilisearch | MIT (code) | not found | no brand guidelines found; the MIT licence names code, not the logo | no: no guidelines found | 2026-12-03 |
| seaweedfs | SeaweedFS | https://github.com/seaweedfs/seaweedfs | Apache-2.0 (code) | not found | no brand or logo guidelines found | no: no guidelines found | 2026-12-03 |
| mailpit | Mailpit | https://github.com/axllent/mailpit | not found | not found | no brand or logo guidelines found | no: no guidelines found | 2026-12-03 |
| adminer | Adminer | https://www.adminer.org | not found | not found | no brand or logo guidelines found | no: no guidelines found | 2026-12-03 |
