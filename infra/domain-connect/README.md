# One-click DNS on Cloudflare

An account with a domain on Cloudflare can create its two records by approving them on a
Cloudflare page, through [Domain Connect](https://developers.cloudflare.com/dns/reference/domain-connect/).
The button shows up on its own once the steps below are done. Until then, and for domains
elsewhere, the records are created by hand.

1. Run `./create-key.sh` and create the TXT records it prints on `oxid.uk`.
2. Restart the API. The log says `one_click=true`.
3. Open a pull request with `oxid.uk.custom-domain.json` in
   [Domain-Connect/Templates](https://github.com/Domain-Connect/Templates).
4. Ask `domain-connect@cloudflare.com` to enable the template, with the link to it, the
   name of the TXT record and "DNS only" as the proxy default.

Cloudflare lists the template when it accepts it. This answers `200` from then on:

```bash
curl -i https://api.cloudflare.com/client/v4/dns/domainconnect/v2/domainTemplates/providers/oxid.uk/services/custom-domain
```

A change to the template file has to go through steps 3 and 4 again.
