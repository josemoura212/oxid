/**
 * Every call the extension makes, and the credential it makes them with.
 *
 * The token is not the session cookie, and could not be: extensions do not share
 * cookies with the site in any way that holds across browsers. It is also better
 * on its own terms — revocable by itself, so uninstalling here does not sign
 * anyone out of the site.
 */

/** Where the shortener lives. Overridable so a development build can point at a
 *  local API without editing source. */
export const DEFAULT_BASE = "https://oxid.uk";

const TOKEN_KEY = "token";
const BASE_KEY = "base";

/** What a shorten produced: the part of `oxid_shared::ShortenResponse` used here. */
export interface Shortened {
  code: string;
  short_url: string;
  long_url: string;
}

/**
 * The reasons a shorten does not produce a link, kept apart from each other
 * because the extension answers each one differently: missing credentials open
 * the options page, a rejected one says so, and a network failure is worth
 * retrying.
 */
export type Failure =
  | { kind: "no-token" }
  | { kind: "unauthorized" }
  /** Declared in the manifest but not granted — Firefox, until the person says
   *  yes. Kept apart from `offline` because the two look identical from a failed
   *  fetch and need opposite responses: one opens the options page, the other is
   *  worth retrying. */
  | { kind: "no-permission" }
  | { kind: "refused"; message: string }
  | { kind: "offline" };

export type Result = { ok: true; value: Shortened } | { ok: false; error: Failure };

/**
 * `browser` in Firefox and Safari, `chrome` in Chrome and Edge. Firefox and
 * Safari also expose `chrome` for compatibility, but only the `browser`
 * namespace is promise-based there without a polyfill — so preferring it means
 * the same `await` works everywhere and no shim ships.
 */
const api: typeof chrome =
  (globalThis as { browser?: typeof chrome }).browser ?? chrome;

export { api };

/**
 * Whether the browser has actually granted access to the API host.
 *
 * Declaring `host_permissions` is not the same as holding it. Chrome grants it
 * at install; **Firefox treats it as opt-in under MV3** and hands the extension
 * nothing until the person says yes. An extension that only declares it works in
 * one browser and fails in the other with a network error that looks like the
 * server is down.
 */
export async function hasHostAccess(base?: string): Promise<boolean> {
  const origin = `${base ?? (await readBase())}/*`;

  return api.permissions.contains({ origins: [origin] });
}

/**
 * Asks for it. Must be called from a user gesture — a click — or the browser
 * refuses without prompting, which is why this lives behind the options page's
 * save button rather than running at startup.
 */
export async function requestHostAccess(base: string): Promise<boolean> {
  return api.permissions.request({ origins: [`${base}/*`] });
}

export async function readToken(): Promise<string | null> {
  const stored = await api.storage.local.get(TOKEN_KEY);
  const token = stored[TOKEN_KEY];

  return typeof token === "string" && token.length > 0 ? token : null;
}

export async function writeToken(token: string): Promise<void> {
  await api.storage.local.set({ [TOKEN_KEY]: token.trim() });
}

export async function clearToken(): Promise<void> {
  await api.storage.local.remove(TOKEN_KEY);
}

export async function readBase(): Promise<string> {
  const stored = await api.storage.local.get(BASE_KEY);
  const base = stored[BASE_KEY];

  return typeof base === "string" && base.length > 0 ? base : DEFAULT_BASE;
}

export async function writeBase(base: string): Promise<void> {
  // Trailing slash stripped here rather than at every call site: the API paths
  // all start with one, and `https://oxid.uk//v1/shorten` is a 404 nobody would
  // think to look for in storage.
  await api.storage.local.set({ [BASE_KEY]: base.trim().replace(/\/+$/, "") });
}

/** The API explains itself in English, so its problem type picks the sentence. The
 *  body may not be JSON: a proxy in the way, or the rate limiter's plain text. */
async function refusal(response: Response): Promise<string> {
  const problem = await response
    .json()
    .then((body: { type?: string }) => body.type?.split("/").pop())
    .catch(() => undefined);

  if (problem === "url-too-long") {
    return "Este endereço é longo demais para encurtar.";
  }
  if (problem === "invalid-url") {
    return "O endereço desta página não pode ser encurtado.";
  }
  if (response.status === 429) {
    return "Muitos pedidos seguidos. Espere alguns segundos e tente de novo.";
  }
  if (response.status >= 500) {
    return "Algo falhou do nosso lado. Tente de novo em instantes.";
  }

  return `O servidor recusou o pedido (${response.status}).`;
}

/**
 * Shortens one URL.
 *
 * Only http and https are sent. A browser tab can be sitting on `about:blank`,
 * a `file://` path or the extension's own options page, and the server would
 * reject all three — asking it is a round trip to learn something already
 * known, and the answer would arrive as a generic error.
 */
export async function shorten(url: string): Promise<Result> {
  if (!/^https?:\/\//i.test(url)) {
    return {
      ok: false,
      error: {
        kind: "refused",
        message: "Esta página não pode ser encurtada. Só endereços http e https.",
      },
    };
  }

  const token = await readToken();
  if (token === null) {
    return { ok: false, error: { kind: "no-token" } };
  }

  const base = await readBase();

  // Checked before the fetch rather than inferred from its failure: a refused
  // request and an unreachable host both surface as the same rejected promise,
  // and telling someone the server is down when the browser simply never let us
  // ask is the wrong instruction.
  if (!(await hasHostAccess(base))) {
    return { ok: false, error: { kind: "no-permission" } };
  }

  let response: Response;
  try {
    response = await fetch(`${base}/v1/shorten`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({ url }),
    });
  } catch (cause) {
    // Logged rather than swallowed. This branch is where a failure with no
    // visible cause ends up, and a silent catch here is what made the first
    // report of it "the badge went red and the console is empty".
    console.error("oxid: request to the API failed", cause);
    return { ok: false, error: { kind: "offline" } };
  }

  if (response.status === 401) {
    return { ok: false, error: { kind: "unauthorized" } };
  }

  if (!response.ok) {
    return { ok: false, error: { kind: "refused", message: await refusal(response) } };
  }

  return { ok: true, value: (await response.json()) as Shortened };
}
