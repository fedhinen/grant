"use strict";

const HOST = "local.grant.containers";
const VERSION = 1;
const RECEIVER = "grant.receiver";
const REQUEST_ID = /^[0-9a-f]{32}$/;
const ACCESS_ID = /^[a-zA-Z0-9_-]{1,128}$/;
const IAM = /^https:\/\/[0-9]{12}\.signin\.aws\.amazon\.com\/console\/$/;
const FEDERATION = "https://signin.aws.amazon.com/federation";
// console.aws.amazon.com or one subdomain of it: a region or a service like s3.
const CONSOLE_HOST = /^(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)?console\.aws\.amazon\.com$/;
const MAX_DESTINATION = 2048;

let port;
let queue = Promise.resolve();

function serialize(operation) {
  const result = queue.then(operation);
  queue = result.catch(() => {});
  return result;
}

function id() {
  return crypto.randomUUID().replaceAll("-", "");
}

function exchange(body) {
  if (!port) {
    const connection = browser.runtime.connectNative(HOST);
    connection.onDisconnect.addListener(() => {
      if (port === connection) port = undefined;
    });
    port = connection;
  }
  const connection = port;
  const requestId = id();
  return new Promise((resolve, reject) => {
    const finish = (error, response) => {
      clearTimeout(timeout);
      connection.onMessage.removeListener(onMessage);
      connection.onDisconnect.removeListener(onDisconnect);
      if (error) reject(error);
      else resolve(response);
    };
    const onMessage = (response) => {
      if (response?.v !== VERSION || response.id !== requestId || !response.body) {
        finish(new Error("protocol"));
        connection.disconnect();
        if (port === connection) port = undefined;
        return;
      }
      finish(null, response.body);
    };
    const onDisconnect = () => finish(new Error("host"));
    const timeout = setTimeout(() => {
      finish(new Error("host"));
      connection.disconnect();
      if (port === connection) port = undefined;
    }, 3000);

    connection.onMessage.addListener(onMessage);
    connection.onDisconnect.addListener(onDisconnect);
    try {
      connection.postMessage({ v: VERSION, id: requestId, body });
    } catch {
      finish(new Error("host"));
      if (port === connection) port = undefined;
    }
  });
}

function validDelivery(delivery) {
  return delivery?.v === VERSION
    && typeof delivery.id === "string" && REQUEST_ID.test(delivery.id)
    && typeof delivery.access_id === "string" && ACCESS_ID.test(delivery.access_id)
    && typeof delivery.alias === "string" && Array.from(delivery.alias).length <= 64
    && Number.isSafeInteger(delivery.expires_at_ms);
}

// Any page of the AWS console, as Grant's federation.rs accepts it.
function validConsole(destination) {
  if (typeof destination !== "string" || destination.length > MAX_DESTINATION) return false;
  let url;
  try {
    url = new URL(destination);
  } catch {
    return false;
  }
  return url.href === destination && url.protocol === "https:"
    && !url.username && !url.password && !url.port && CONSOLE_HOST.test(url.hostname);
}

// Only the canonical sign-in URL Grant builds from the CLI session.
function validFederated(url) {
  if (url.origin + url.pathname !== FEDERATION || url.username || url.password
      || url.port || url.hash) return false;
  const entries = [...url.searchParams];
  if (entries.length !== 4) return false;
  const [[action, login], [issuer, grant], [dest, destination], [name, token]] = entries;
  return action === "Action" && login === "login"
    && issuer === "Issuer" && grant === "Grant"
    && dest === "Destination" && validConsole(destination)
    && name === "SigninToken" && token.length >= 1 && token.length <= 8192
    && /^[\x21-\x7e]+$/.test(token)
    && new URLSearchParams(entries).toString() === url.search.slice(1);
}

function validDestination(delivery) {
  if (typeof delivery.url !== "string") return false;
  let url;
  try {
    url = new URL(delivery.url);
  } catch {
    return false;
  }
  // Compare the full canonical URL too; JS regex $ also matches before a final newline.
  if (url.href !== delivery.url) return false;
  if (delivery.kind === "iam") return IAM.test(delivery.url);
  if (delivery.kind === "federated") return validFederated(url);
  if (delivery.kind !== "sso" || url.protocol !== "https:" || url.username
      || url.password || url.port || url.search) return false;
  const portal = (/^[a-z0-9-]+\.awsapps\.com$/.test(url.hostname) && url.pathname === "/start/")
    || (/^ssoins-[a-f0-9]+\.portal\.(?!cn-|us-gov-)(?:[a-z0-9]+-){2,}[a-z0-9]*[0-9]\.app\.aws$/.test(url.hostname)
      && url.pathname === "/");
  if (!portal || !url.hash.startsWith("#/console?")) return false;
  const fragment = url.hash.slice("#/console?".length);
  const params = new URLSearchParams(fragment);
  const account = params.get("account_id");
  const role = params.get("role_name");
  const destination = params.get("destination");
  const canonical = { account_id: account, role_name: role };
  if (destination !== null) {
    if (!validConsole(destination)) return false;
    canonical.destination = destination;
  }
  return account?.length === 12 && !/[^0-9]/.test(account)
    && role?.length >= 1 && role.length <= 64 && !/[^a-zA-Z0-9_+=,.@-]/.test(role)
    && new URLSearchParams(canonical).toString() === fragment;
}

// Containers whose federated sign-in was just opened, until a deadline in ms.
const signingIn = new Map();
const SIGN_IN_WAIT_MS = 5000;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// Whether a container already holds a console session: an aws-creds cookie
// on the console that has not expired. Reads names, domains and expiry only.
async function liveSession(storeId) {
  const cookies = await browser.cookies.getAll({ storeId, name: "aws-creds" });
  const soon = Date.now() / 1000 + 60;
  return cookies.some(({ domain, expirationDate }) => {
    const host = domain.replace(/^\./, "");
    return (host === "console.aws.amazon.com" || host.endsWith(".console.aws.amazon.com"))
      && typeof expirationDate === "number" && expirationDate > soon;
  });
}

// A new federated sign-in replaces the container's console session and signs
// out its open tabs. With a session in place, go straight to the destination.
async function consoleUrl(delivery, storeId) {
  if (delivery.kind !== "federated") return delivery.url;
  const destination = new URL(delivery.url).searchParams.get("Destination");
  const deadline = Math.min(signingIn.get(storeId) ?? 0, delivery.expires_at_ms - 1500);
  let live = await liveSession(storeId);
  while (!live && Date.now() < deadline) {
    await sleep(250);
    live = await liveSession(storeId);
  }
  if (live) return destination;
  signingIn.set(storeId, Date.now() + SIGN_IN_WAIT_MS);
  return delivery.url;
}

async function open(delivery) {
  if (!validDestination(delivery)) return "invalid_destination";
  if (delivery.expires_at_ms <= Date.now()) return "expired";

  let identities;
  try {
    identities = await browser.contextualIdentities.query({});
  } catch {
    return "containers_unavailable";
  }

  try {
    const key = `grant.container.${delivery.access_id}`;
    const stored = (await browser.storage.local.get(key))[key];
    let identity = identities.find(({ cookieStoreId }) => cookieStoreId === stored);
    if (!identity) {
      identity = await browser.contextualIdentities.create({
        name: delivery.alias || "Grant",
        color: "blue",
        icon: "briefcase",
      });
      try {
        await browser.storage.local.set({ [key]: identity.cookieStoreId });
      } catch {
        await browser.contextualIdentities.remove(identity.cookieStoreId).catch(() => {});
        return "open_failed";
      }
    }
    const url = await consoleUrl(delivery, identity.cookieStoreId);
    if (delivery.expires_at_ms <= Date.now()) return "expired";
    const tab = await browser.tabs.create({
      cookieStoreId: identity.cookieStoreId,
      url,
    });
    if (tab.cookieStoreId !== identity.cookieStoreId) {
      await browser.tabs.remove(tab.id).catch(() => {});
      return "open_failed";
    }
    return "opened";
  } catch {
    return "open_failed";
  }
}

async function receiverId() {
  const stored = (await browser.storage.local.get(RECEIVER))[RECEIVER];
  if (stored) return stored;
  const receiver = id();
  await browser.storage.local.set({ [RECEIVER]: receiver });
  return receiver;
}

async function poll() {
  const receiver = await receiverId();
  let response = await exchange({ op: "poll", receiver });
  if (response.status === "error" && response.code === "unlinked") {
    // The first profile with the extension links itself. Another profile
    // keeps the link until the person chooses this one in the panel.
    const claimed = await exchange({ op: "claim", receiver });
    if (claimed.status !== "ready" || !claimed.linked) return;
    response = await exchange({ op: "poll", receiver });
  }
  if (response.status !== "deliver") return;
  const { delivery } = response;
  if (!validDelivery(delivery)) return;
  const outcome = await open(delivery);
  await exchange({
    op: "complete",
    receipt: { v: VERSION, id: delivery.id, access_id: delivery.access_id, outcome },
  });
}

async function keepPolling() {
  try {
    await serialize(poll);
  } catch {
    // Grant times out with a setup message. The popup can diagnose the host.
  }
  setTimeout(keepPolling, 1000);
}

async function setup(link) {
  try {
    const receiver = await receiverId();
    const response = await exchange({ op: "ping", receiver });
    if (response.status !== "ready") return { status: "version" };
    try {
      await browser.contextualIdentities.query({});
    } catch {
      return { status: "containers" };
    }
    if (link) {
      const linked = await exchange({ op: "link", receiver });
      return { status: linked.status === "ready" && linked.linked ? "linked" : "host" };
    }
    if (response.linked) return { status: "linked" };
    const claimed = await exchange({ op: "claim", receiver });
    return { status: claimed.status === "ready" && claimed.linked ? "linked" : "unlinked" };
  } catch (error) {
    return { status: error.message === "protocol" ? "version" : "host" };
  }
}

browser.runtime.onMessage.addListener((message, sender) => {
  if (sender.url !== browser.runtime.getURL("popup.html")) return undefined;
  if (message === "status" || message === "link") {
    return serialize(() => setup(message === "link"));
  }
  return undefined;
});
keepPolling();
