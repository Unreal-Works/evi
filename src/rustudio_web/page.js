// evi adds this to the page of Rustudio web, before Rustudio starts. It opens the
// place, brings plugins along and connects them to evi dev. All of this relies on how
// Rustudio works inside, so it says so when something isn't as expected.
"use strict";
(() => {
  const evi = JSON.parse(document.getElementById("evi-session").textContent);
  // What Rustudio itself uses is replaced below.
  const request = window.fetch.bind(window);

  function problem(text) {
    console.error(`[evi] ${text}`);
    let box = document.getElementById("evi-problem");
    if (!box) {
      box = document.createElement("div");
      box.id = "evi-problem";
      box.style.cssText =
        "position:fixed;left:50%;top:12px;transform:translateX(-50%);z-index:100;max-width:560px;" +
        "padding:10px 14px;border-radius:8px;background:#5b1f24;color:#fff;font:14px/1.4 sans-serif;" +
        "white-space:pre-line;cursor:pointer";
      box.title = "Click to hide";
      box.onclick = () => box.remove();
      document.body.append(box);
    }
    box.textContent = text;
  }
  const mismatch = (what) =>
    problem(
      `evi can't ${what}, because Rustudio web isn't what evi expects.\n` +
        `This evi is made for version ${evi.version}. Try updating evi.`,
    );

  async function load(path, options) {
    const response = await request(path, { cache: "no-store", ...options });
    if (!response.ok) throw new Error((await response.text()) || `status ${response.status}`);
    return response;
  }

  const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  // Rustudio removes this when it's ready, and shows its own errors in it.
  async function started() {
    while (document.readyState !== "complete" || document.getElementById("loading_overlay")) {
      await pause(100);
    }
  }

  // After the start, Rustudio still gets fonts and more from Roblox. Each time it's done
  // with some, 0.11.4 crashes if a plugin shows text at that moment. So plugins wait
  // until nothing was going on for a while. Its source already has a fix for it.
  const QUIET_CHECKS = 4;
  const QUIET_CHECK_MS = 250;
  const QUIET_MAX_MS = 60_000;
  let loading = 0;
  let loads = 0;
  function watched(load) {
    loading += 1;
    loads += 1;
    const done = () => (loading -= 1);
    load.then(done, done);
    return load;
  }
  for (const [type, name] of [
    [Response, "arrayBuffer"],
    [window.Cache, "match"],
  ]) {
    const original = type?.prototype[name];
    if (!original) continue;
    type.prototype[name] = function (...options) {
      return watched(original.apply(this, options));
    };
  }
  async function quiet() {
    await started();
    const start = performance.now();
    for (let checks = 0; checks < QUIET_CHECKS && performance.now() - start < QUIET_MAX_MS; ) {
      const before = loads;
      await pause(QUIET_CHECK_MS);
      checks = loading === 0 && loads === before ? checks + 1 : 0;
    }
  }

  // Plugins. Rustudio looks for them in the browser's storage until that is ready.
  // Handing them over there leaves nothing in the storage.
  const store = window.__rswPluginsIdb;
  if (typeof store?.ready !== "function" || typeof store?.takeInitial !== "function") {
    mismatch("load plugins");
  } else {
    let files = null;
    let taken = false;
    const loaded = Promise.all(
      evi.plugins.map(async ({ url, path, name }) => {
        try {
          const response = await load(url);
          return { key: path, bytes: new Uint8Array(await response.arrayBuffer()) };
        } catch (error) {
          problem(`evi couldn't load the plugin ${name}: ${error.message}`);
          return null;
        }
      }),
    );
    Promise.all([loaded, quiet()]).then(async ([loaded]) => {
      files = loaded.filter((file) => file !== null);
      // Rustudio only looks when it draws, which this makes it do.
      while (!taken) {
        window.dispatchEvent(new Event("resize"));
        await pause(QUIET_CHECK_MS);
      }
    });
    const { ready, takeInitial } = store;
    store.ready = () => files !== null && ready();
    store.takeInitial = () => {
      taken = true;
      const stored = takeInitial();
      if (!stored) return stored;
      const ours = new Set(files.map((file) => file.key));
      return stored.filter((file) => !ours.has(file.key)).concat(files);
    };
  }

  // Rustudio only looks for plugins from the Creator Store that are on this list. As
  // such, they have to ask before they make requests or change scripts.
  try {
    const key = "rustudio.plugin_meta.v1.0";
    const mark = "From Roblox Studio, by evi";
    const list = JSON.parse(localStorage.getItem(key) ?? "{}");
    const installed = evi.plugins.filter((plugin) => plugin.asset);
    list.pluginMetadata = (list.pluginMetadata ?? [])
      .filter(
        (plugin) =>
          plugin.description !== mark &&
          !installed.some(({ asset }) => asset === plugin.pluginAssetId),
      )
      .concat(
        installed.map(({ asset, version, name }) => ({
          pluginAssetId: asset,
          assetVersionId: version,
          enabled: true,
          pluginName: name,
          description: mark,
          localOnly: true,
        })),
      );
    localStorage.setItem(key, JSON.stringify(list));
  } catch (error) {
    problem(`evi couldn't list the plugins from Roblox Studio: ${error.message}`);
  }

  // WebSockets for evi's plugin, see stream.luau. Each request gets the next message.
  const streams = new Map();
  const POLL_MS = 20_000;
  function stream(method, path) {
    const [, id, target] = /^\/rustudio\/stream\/([^/]+)(\/.*)$/.exec(path);
    let state = streams.get(id);
    if (method === "DELETE") {
      state?.socket.close();
      streams.delete(id);
      return new Response(null, { status: 204 });
    }
    if (!state) {
      const socket = new WebSocket(`ws://${location.host}${target}`);
      socket.binaryType = "arraybuffer";
      state = { socket, messages: [], closed: false, waiting: null };
      const wake = () => state.waiting?.();
      socket.onmessage = ({ data }) => {
        state.messages.push(data);
        wake();
      };
      socket.onclose = () => {
        state.closed = true;
        wake();
      };
      streams.set(id, state);
    }
    return new Promise((resolve) => {
      const answer = (status, body = null) => {
        clearTimeout(timer);
        state.waiting = null;
        resolve(new Response(body, { status }));
      };
      const next = () => {
        if (state.messages.length > 0) {
          answer(200, state.messages.shift());
        } else if (state.closed) {
          streams.delete(id);
          answer(410);
        }
      };
      const timer = setTimeout(() => answer(204), POLL_MS);
      state.waiting = next;
      next();
    });
  }

  // Requests of plugins and the game. Those to evi dev go to where the page is from,
  // since browsers would refuse them otherwise.
  window.fetch = async (resource, options) => {
    if (typeof resource !== "string" || !/^https?:/i.test(resource)) {
      return watched(request(resource, options));
    }
    const url = new URL(resource);
    const toEvi =
      url.protocol === "http:" &&
      url.port === location.port &&
      ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
    if (!toEvi) {
      // Rustudio adds these like Studio does. With them, most sites refuse browsers.
      const headers = new Headers(options?.headers);
      for (const name of ["traceparent", "cache-control", "roblox-id"]) headers.delete(name);
      return watched(request(resource, { ...options, headers }));
    }
    const path = url.pathname + url.search;
    if (path.startsWith("/rustudio/stream/")) return stream(options?.method ?? "GET", path);
    // The rest there is for this script only, not for plugins.
    if (/^\/+rustudio(\/|$)/i.test(decodeURIComponent(url.pathname))) {
      return new Response(null, { status: 404 });
    }
    return request(path, options);
  };

  // Saving. Rustudio web can only download the place.
  const { click } = HTMLAnchorElement.prototype;
  HTMLAnchorElement.prototype.click = function () {
    if (this.download !== evi.place || !this.href.startsWith("blob:")) return click.call(this);
    // Rustudio lets go of the file later on, so get hold of it right away.
    request(this.href)
      .then((response) => response.blob())
      .then((body) => load("evi/place", { method: "PUT", body }))
      .catch((error) => problem(`evi couldn't save ${evi.place}: ${error.message}`));
  };

  // The place. Rustudio opens files that get dropped on it.
  const TAKE_MS = 15_000;
  async function open() {
    const place = load("evi/place").then((response) => response.arrayBuffer());
    // Handled below, but it can fail before that.
    place.catch(() => {});
    await started();
    const canvas = document.getElementById("rustudio_canvas");
    if (!canvas) return mismatch("open the place");
    const file = new File([await place], evi.place);
    let taken = false;
    const { arrayBuffer } = Blob.prototype;
    Blob.prototype.arrayBuffer = function () {
      taken ||= this instanceof File && this.name === file.name && this.size === file.size;
      return arrayBuffer.call(this);
    };
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(file);
    const { left, top, width, height } = canvas.getBoundingClientRect();
    const where = { clientX: left + width / 2, clientY: top + height / 2 };
    for (const type of ["dragenter", "dragover", "drop"]) {
      canvas.dispatchEvent(
        new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer, ...where }),
      );
    }
    for (let waited = 0; !taken && waited < TAKE_MS; waited += 100) await pause(100);
    Blob.prototype.arrayBuffer = arrayBuffer;
    if (!taken) mismatch("open the place");
  }
  open().catch((error) => problem(`evi couldn't open ${evi.place}: ${error.message}`));
})();
