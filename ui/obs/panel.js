"use strict";

const queueView = location.pathname === "/queue";
const root = document.querySelector(queueView ? "#queue" : "#player");
const status = document.querySelector("#status");
const tracks = document.querySelector("#tracks");
const title = document.querySelector("#title");
const artist = document.querySelector("#artist");
const mode = document.querySelector("#mode");
const play = document.querySelector("#play");
const playLabel = play.querySelector("span");
const playIcon = document.querySelector("#play-icon");
const pauseIcon = document.querySelector("#pause-icon");
const wave = document.querySelector('[data-action="wave"]');
const cover = document.createElement("img");
cover.alt = "";
cover.referrerPolicy = "no-referrer";
cover.hidden = true;
document.querySelector(".artwork").append(cover);
let coverUrl;
cover.addEventListener("load", () => { cover.hidden = false; });
cover.addEventListener("error", () => { cover.hidden = true; });
let state;
let queueKey;
let busy = false;
let connected = false;
let sending = false;
let actionError = "";
root.hidden = false;
document.title = queueView ? "Очередь — Wave Lite" : "Плеер — Wave Lite";

function button(label, action, index, id) {
    const element = document.createElement("button");
    element.className = "row-action";
    const text = document.createElement("span");
    text.textContent = label;
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(svg.namespaceURI, "path");
    if (action === "jump") {
        path.setAttribute("d", "m8 5 12 7-12 7z");
        path.setAttribute("fill", "currentColor");
    } else {
        path.setAttribute("d", "m6 6 12 12M18 6 6 18");
        path.setAttribute("stroke", "currentColor");
        path.setAttribute("stroke-width", "2");
        path.setAttribute("stroke-linecap", "round");
    }
    svg.append(path);
    element.append(svg, text);
    element.dataset.action = action;
    element.dataset.index = index;
    element.dataset.id = id;
    return element;
}

function drawQueue(queue) {
    const key = JSON.stringify(queue);
    if (queueKey === key) return;
    queueKey = key;
    tracks.replaceChildren(...queue.map((track, index) => {
        const row = document.createElement("li");
        const details = document.createElement("div");
        details.className = "track";
        const name = document.createElement("strong");
        name.textContent = track.title;
        const byline = document.createElement("span");
        byline.className = "artist";
        byline.textContent = track.artists;
        details.append(name, byline);
        const jump = button("Включить", "jump", index, track.id);
        const remove = button("Убрать", "remove", index, track.id);
        jump.setAttribute("aria-label", "Включить " + track.title);
        remove.setAttribute("aria-label", "Убрать " + track.title + " из очереди");
        jump.title = jump.getAttribute("aria-label");
        remove.title = remove.getAttribute("aria-label");
        row.append(details, jump, remove);
        return row;
    }));
}

function draw() {
    if (state) {
        if (queueView) {
            drawQueue(state.queue);
        } else {
            title.textContent = state.track?.title || "Wave Lite";
            artist.textContent = state.track?.artists || "";
            mode.hidden = !state.wave;
            const label = state.playing ? "Пауза" : "Слушать";
            playLabel.textContent = label;
            play.setAttribute("aria-label", label);
            play.title = label;
            playIcon.toggleAttribute("hidden", state.playing);
            pauseIcon.toggleAttribute("hidden", !state.playing);
            wave.classList.toggle("wave-active", state.wave);
            if (coverUrl !== state.track?.cover) {
                coverUrl = state.track?.cover;
                cover.hidden = true;
                if (coverUrl) cover.src = coverUrl;
                else cover.removeAttribute("src");
            }
        }
    }

    for (const element of root.querySelectorAll("button")) {
        const command = element.dataset.action;
        element.disabled = !connected || !state?.ready
            || (command === "previous" && !state.track)
            || (command === "next" && !state.track && !state.queue.length);
    }
    status.textContent = !connected
        ? "Wave Lite недоступен. Переподключаемся…"
        : actionError || (!state.ready
            ? "Войдите в аккаунт в Wave Lite."
            : queueView && !state.queue.length ? "Очередь пуста."
            : !queueView && state.loading ? "Загружаем трек…" : "");
}

async function refresh() {
    if (busy) return;
    busy = true;
    try {
        const response = await fetch("/state", { cache: "no-store" });
        if (!response.ok) throw new Error();
        state = await response.json();
        connected = true;
    } catch {
        connected = false;
    } finally {
        busy = false;
        draw();
    }
}

root.addEventListener("click", async event => {
    const element = event.target.closest("button[data-action]");
    if (!element || element.disabled || sending) return;
    const command = { action: element.dataset.action };
    if (element.dataset.index !== undefined) {
        command.index = Number(element.dataset.index);
        command.id = element.dataset.id;
    }
    sending = true;
    root.setAttribute("aria-busy", "true");
    actionError = "";
    draw();
    try {
        const response = await fetch("/action", {
            method: "POST",
            headers: { "Content-Type": "application/json", "X-Wave-OBS": "1" },
            body: JSON.stringify(command),
        });
        if (!response.ok) actionError = (await response.json()).error || "Не удалось выполнить команду.";
    } catch {
        actionError = "Не удалось связаться с Wave Lite.";
    } finally {
        sending = false;
        root.removeAttribute("aria-busy");
        await refresh();
        draw();
    }
});

refresh();
setInterval(refresh, 1000);
