// Keeps the parts of a page marked `data-follows` as the server would render
// them now, without a load. Each names the topics it shows; the server
// says when something changed under one of them (never what), the page is
// asked for again in the background, and what differs in those parts is
// put in place. Without this script the page stays as it loaded.

const at = document.querySelector('meta[name="timada-live"]')?.content;
const parts = (page) => [...page.querySelectorAll("[data-follows]")];
const topics = [...new Set(parts(document).flatMap((part) => part.dataset.follows.split(/\s+/)))].filter(Boolean);

// The page is read at most this often, however fast the changes come.
const EVERY = 1000;

let reading = false;
let wanted = false;
let timer = null;
let last = -EVERY;
// Up to which event the server said it had shown the store, the last
// time it told this page of a change. Handed back with the next read: the
// node that answers may not be the one that told, and waits until it has
// shown as much.
let after = "";
// A page already read whose parts could not all be put in place yet.
let held = null;
// A form was sent a moment ago: the browser is on its way to another page,
// which may show something once (a new key). This one is not read until
// then, or it would be shown to nobody.
let leaving = 0;

// Whether the user changed a field, compared with what the page gave it.
function changed(field) {
  if (field.matches("select")) {
    const options = [...field.options];
    if (field.multiple) {
      return options.some((option) => option.selected !== option.defaultSelected);
    }
    const given = options.findLastIndex((option) => option.defaultSelected);
    return field.selectedIndex !== (given < 0 ? options.findIndex((option) => !option.disabled) : given);
  }
  if (field.matches("textarea")) {
    return field.value !== field.defaultValue;
  }
  if (field.type === "checkbox" || field.type === "radio") {
    return field.checked !== field.defaultChecked;
  }
  if (field.type === "file") {
    return field.files.length > 0;
  }
  if (["hidden", "submit", "button", "reset", "image"].includes(field.type)) {
    return false;
  }
  return field.value !== field.defaultValue;
}

// A part the user is busy in is left alone: a field they changed or are
// typing in, or an open dialog. Putting a new row above a half-filled form
// would leave what was typed in front of another row's button.
function inUse(part) {
  const focused = document.activeElement;
  if (
    focused &&
    part.contains(focused) &&
    focused.matches('input:not([type="submit"], [type="button"], [type="reset"]), textarea, select, [contenteditable]')
  ) {
    return true;
  }
  if (part.querySelector("dialog[open]")) {
    return true;
  }
  return [...part.querySelectorAll("input, textarea, select")].some(changed);
}

// Puts a copy of `next` in the place of `now`, and the focus back where it
// stood. A copy: the page read stays whole, to be shown again if a part of
// it had to wait.
function replace(now, next) {
  next = document.importNode(next, true);
  const focused = document.activeElement;
  let path = null;
  if (focused && now.contains(focused)) {
    path = [];
    for (let node = focused; node !== now; node = node.parentElement) {
      path.unshift([...node.parentElement.children].indexOf(node));
    }
  }
  now.replaceWith(next);
  if (path) {
    const same = path.reduce((node, index) => node?.children[index], next);
    if (same?.tagName === focused.tagName) {
      same.focus({ preventScroll: true });
    }
  }
}

// What a script of the page, or the user, sets on an element after the
// server rendered it: shown or not, open or not. Left as it stands.
const OWN = ["open", "hidden", "style"];

// Makes `now` read as `next`, touching only what differs: a part built the
// same way keeps its nodes, and takes the new attributes and texts; one
// built differently is replaced. Says whether anything differed; with
// `look`, nothing is touched.
function settle(now, next, look) {
  if (now.isEqualNode(next)) {
    return false;
  }
  const before = [...now.childNodes];
  const after = [...next.childNodes];
  const alike =
    now.tagName === next.tagName &&
    before.length === after.length &&
    before.every(
      (node, index) =>
        node.nodeType === after[index].nodeType &&
        node.nodeName === after[index].nodeName &&
        (node.id ?? "") === (after[index].id ?? ""),
    );
  if (!alike) {
    if (!look) {
      replace(now, next);
    }
    return true;
  }
  let differed = false;
  for (const { name } of [...now.attributes]) {
    if (!OWN.includes(name) && !next.hasAttribute(name)) {
      differed = true;
      if (!look) {
        now.removeAttribute(name);
      }
    }
  }
  for (const { name, value } of next.attributes) {
    if (!OWN.includes(name) && now.getAttribute(name) !== value) {
      differed = true;
      if (!look) {
        now.setAttribute(name, value);
      }
    }
  }
  before.forEach((node, index) => {
    if (node.nodeType === Node.ELEMENT_NODE) {
      differed = settle(node, after[index], look) || differed;
    } else if (node.nodeValue !== after[index].nodeValue) {
      differed = true;
      if (!look) {
        node.nodeValue = after[index].nodeValue;
      }
    }
  });
  return differed;
}

// Puts the parts of `page` in place. Those in use wait, marked
// `data-follows-held`: the page is held until the user leaves the field.
function show(page) {
  const now = parts(document);
  const next = parts(page);
  held = null;
  if (now.length !== next.length) {
    // Not the page that was asked for: signed out, or it is gone.
    return;
  }
  now.forEach((part, index) => {
    // The mark is this script's own: the server never renders it.
    part.removeAttribute("data-follows-held");
    if (!inUse(part)) {
      settle(part, next[index], false);
    } else if (settle(part, next[index], true)) {
      held = page;
      part.setAttribute("data-follows-held", "");
    }
  });
}

async function read() {
  reading = true;
  wanted = false;
  try {
    const headers = { Accept: "text/html" };
    if (after) {
      headers["Timada-Told-After"] = after;
    }
    const response = await fetch(location.href, { headers });
    if (response.ok && !response.redirected) {
      show(new DOMParser().parseFromString(await response.text(), "text/html"));
    }
  } catch {
    // Offline: the next change, or the connection coming back, asks again.
  } finally {
    reading = false;
    last = performance.now();
    if (wanted) {
      soon();
    }
  }
}

// Asks for the page once the last read is a moment old, and not while
// nobody looks at it.
function soon() {
  wanted = true;
  if (reading || timer !== null || document.hidden) {
    return;
  }
  timer = setTimeout(
    () => {
      timer = null;
      read();
    },
    Math.max(0, last + EVERY - performance.now(), leaving - performance.now()),
  );
}

addEventListener("submit", (event) => {
  // After the page's own scripts: one of them may send the form itself.
  setTimeout(() => {
    if (!event.defaultPrevented) {
      leaving = performance.now() + 5000;
    }
  });
});

// One connection per page that is looked at: a browser allows a site only
// a few at a time on HTTP/1.1, and a tab left in the background would keep
// one of them.
let source = null;

function listen() {
  let opened = false;
  source = new EventSource(`${at}?topics=${encodeURIComponent(topics.join(","))}`);
  source.addEventListener("message", (event) => {
    after = event.lastEventId || after;
    soon();
  });
  // A connection that comes back may have missed changes.
  source.addEventListener("open", () => {
    if (opened) {
      soon();
    }
    opened = true;
  });
}

function hush() {
  source?.close();
  source = null;
}

if (at && topics.length > 0) {
  if (!document.hidden) {
    listen();
  }
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      hush();
    } else if (!source) {
      // Whatever changed meanwhile was not heard.
      listen();
      soon();
    }
  });
  // A page kept for "back" holds no connection, and takes one again when
  // it is shown.
  addEventListener("pagehide", hush);
  addEventListener("pageshow", (event) => {
    if (event.persisted && !document.hidden && !source) {
      listen();
      soon();
    }
  });
  // The user left a field: what was held for it may fit now.
  document.addEventListener("focusout", () => {
    setTimeout(() => {
      if (held) {
        show(held);
      }
    });
  });
}
