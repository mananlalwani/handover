const api = globalThis.browser ?? chrome;
const statusLine = document.querySelector("p");
const targets = document.querySelector("main");

async function request(message) {
  const reply = await api.runtime.sendNativeMessage("org.handover.pages", message);
  if (reply.error) throw new Error(reply.error);
  return reply;
}

function unavailable() {
  statusLine.textContent = "Couldn’t reach Handover. Check the native host and desktop connection.";
}

// Runs in the active tab's isolated world. Never return page text or a media source.
function readPosition(expectedUrl, kind) {
  if (location.href !== expectedUrl) return null;
  if (kind === "article") {
    if (scrollY < 1) return null;
    const headings = document.querySelectorAll("article :is(h1,h2,h3,h4,h5,h6)[id], main :is(h1,h2,h3,h4,h5,h6)[id]");
    let current;
    for (const heading of headings) {
      const rect = heading.getBoundingClientRect();
      if (rect.width && rect.height && rect.top <= innerHeight / 4 &&
          (!current || rect.top > current.top)) {
        current = {heading, top: rect.top};
      }
    }
    const heading = current?.heading;
    return heading && document.getElementById(heading.id) === heading ? {anchor: heading.id} : null;
  }

  const player = kind === "youtube" ? document.querySelector("#movie_player") : document;
  if (!player || player.classList?.contains("ad-showing") ||
      player.classList?.contains("ytp-live")) return null;
  const videos = player.querySelectorAll("video");
  if (videos.length !== 1) return null;
  const video = videos[0];
  if (kind === "file" && video.currentSrc.split("#")[0] !== expectedUrl.split("#")[0]) return null;
  if (video.ended || video.seeking || !Number.isFinite(video.duration) ||
      video.currentTime >= video.duration) return null;
  return {seconds: Math.floor(video.currentTime)};
}

async function resumeLink(tab, url) {
  let kind = "article";
  if (["youtube.com", "www.youtube.com", "m.youtube.com"].includes(url.hostname)) {
    if (url.pathname !== "/watch" || !url.searchParams.get("v")) return null;
    kind = "youtube";
  } else if (/\.(mp4|webm|ogv)$/i.test(url.pathname)) {
    kind = "file";
  }
  if (url.hash && (kind === "article" || !/^#t=\d+(?:s)?$/.test(url.hash))) return null;
  const [{result}] = await api.scripting.executeScript({
    target: {tabId: tab.id}, func: readPosition, args: [tab.url, kind],
  });
  if (!result) return null;
  const link = new URL(tab.url);
  let label;
  if (kind === "article") {
    if (typeof result.anchor !== "string" || !/^[\p{L}\p{N}_.-]{1,160}$/u.test(result.anchor)) return null;
    link.hash = encodeURIComponent(result.anchor);
    label = "Start at #" + result.anchor;
  } else {
    const seconds = result.seconds;
    if (!Number.isSafeInteger(seconds) || seconds < 1) return null;
    if (kind === "youtube") {
      link.hash = "";
      link.searchParams.delete("start");
      link.searchParams.set("t", seconds + "s");
    } else {
      link.hash = "t=" + seconds;
    }
    const minutes = Math.floor(seconds / 60);
    label = "Start at " + (minutes >= 60 ? Math.floor(minutes / 60) + ":" +
      String(minutes % 60).padStart(2, "0") : minutes) + ":" + String(seconds % 60).padStart(2, "0");
  }
  return new TextEncoder().encode(link.href).length <= 8192 ? {url: link.href, label} : null;
}

async function show() {
  const [tab] = await api.tabs.query({active: true, currentWindow: true});
  if (!tab || tab.incognito || !/^https?:\/\//i.test(tab.url)) {
    statusLine.textContent = "Choose a regular web page.";
    return;
  }
  const url = new URL(tab.url);
  if (url.username || url.password || new TextEncoder().encode(tab.url).length > 8192) {
    statusLine.textContent = "This address can’t be shared.";
    return;
  }
  const {devices} = await request({action: "list"});
  statusLine.textContent = devices.length ? url.origin : "No paired phones connected.";
  if (!devices.length) return;
  // Restricted pages and loading tabs must still allow ordinary sharing.
  const resume = await Promise.race([
    resumeLink(tab, url).catch(() => null),
    new Promise(resolve => setTimeout(() => resolve(null), 800)),
  ]);
  const option = document.querySelector("label");
  if (resume) {
    document.querySelector("span").textContent = resume.label;
    option.hidden = false;
  }
  for (const {id, name} of devices) {
    const button = document.createElement("button");
    const duplicate = devices.some(d => d.id !== id && d.name === name);
    button.textContent = duplicate ? name + " · " + id.slice(-8) : name;
    button.onclick = async () => {
      const address = resume && document.querySelector("input").checked ? resume.url : tab.url;
      option.hidden = true;
      targets.replaceChildren();
      statusLine.textContent = "Checking page…";
      const [active] = await api.tabs.query({active: true, currentWindow: true}).catch(() => []);
      if (!active || active.incognito || active.id !== tab.id || active.url !== tab.url ||
          (active.pendingUrl && active.pendingUrl !== tab.url)) {
        statusLine.textContent = "The page changed. Reopen Handover to review it.";
        return;
      }
      statusLine.textContent = "Sending…";
      try {
        const title = Array.from(tab.title ?? "").slice(0, 240).join("").replace(/[\x00-\x1f\x7f-\x9f]/g, "");
        const result = await request({action: "send", device: id, url: address, title});
        statusLine.textContent = result.accepted ? "Queued for " + name : "Page wasn’t queued.";
      } catch { unavailable(); }
    };
    targets.append(button);
  }
}
show().catch(unavailable);
