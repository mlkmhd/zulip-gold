const channels = document.getElementById("channels");
const channelName = document.getElementById("channel-name");
const connection = document.getElementById("connection");
const notice = document.getElementById("notice");
const history = document.getElementById("history");
const messages = document.getElementById("messages");
const earlier = document.getElementById("earlier");
const composer = document.getElementById("composer");
const topic = document.getElementById("topic");
const message = document.getElementById("message");
const send = composer.querySelector(".send");
const sendStatus = document.getElementById("send-status");
const csrf = document.getElementById("sign-out").elements.csrfmiddlewaretoken.value;

const lifecycle = new AbortController();
const channelList = new Map();
let active;
let queue;

async function request(path, {query, form, method = "GET", signal = lifecycle.signal} = {}) {
    const url = new URL(path, window.location.origin);
    url.search = new URLSearchParams(query);
    const headers = {"Accept": "application/json", "X-Requested-With": "XMLHttpRequest"};
    if (method !== "GET") {
        headers["X-CSRFToken"] = csrf;
    }
    const response = await fetch(url, {
        method,
        headers,
        signal,
        body: form === undefined ? undefined : new URLSearchParams(form),
        keepalive: method === "DELETE",
    });
    if (response.status === 401) {
        window.location.assign("/login/");
    }
    const data = await response.json().catch(() => undefined);
    if (!response.ok || data?.result !== "success") {
        const error = new Error(data?.msg || "The server could not complete the request.");
        error.code = data?.code;
        throw error;
    }
    return data;
}

function displayMessage(item) {
    const entry = document.createElement("li");
    entry.className = "message";
    entry.dataset.messageId = item.id;
    const metadata = document.createElement("div");
    metadata.className = "message-meta";

    const subject = document.createElement("span");
    subject.className = "message-topic";
    subject.textContent = item.subject || "No topic";
    const sender = document.createElement("strong");
    sender.textContent = item.sender_full_name;
    const date = document.createElement("time");
    date.className = "message-time";
    const timestamp = new Date(item.timestamp * 1000);
    date.dateTime = timestamp.toISOString();
    date.textContent = timestamp.toLocaleString(undefined, {dateStyle: "medium", timeStyle: "short"});
    metadata.append(subject, sender, date);

    const body = document.createElement("p");
    body.className = "message-body";
    body.textContent = item.content;
    entry.append(metadata, body);
    return entry;
}

function render(view, scroll) {
    const nearEnd = history.scrollHeight - history.scrollTop - history.clientHeight < 64;
    const previousHeight = history.scrollHeight;
    const ordered = [...view.messages.values()].sort((left, right) => left.id - right.id);
    messages.replaceChildren(...ordered.map(displayMessage));
    earlier.hidden = view.atStart || ordered.length === 0;
    earlier.disabled = view.loading;
    if (scroll === "earlier") {
        history.scrollTop += history.scrollHeight - previousHeight;
    } else if (scroll === "latest" || nearEnd) {
        history.scrollTop = history.scrollHeight;
    }
}

async function loadPage(view, before) {
    view.loading = true;
    earlier.disabled = true;
    try {
        const page = await request("/json/messages", {
            query: {
                anchor: before ?? "newest",
                num_before: 40,
                num_after: 0,
                include_anchor: false,
                apply_markdown: false,
                narrow: JSON.stringify([{operator: "channel", operand: view.channel.stream_id}]),
            },
        });
        if (active !== view) {
            return;
        }
        for (const item of page.messages) {
            view.messages.set(item.id, item);
        }
        view.atStart = page.found_oldest;
        notice.textContent = view.messages.size === 0 ? "No messages in this channel yet." : "";
        render(view, before === undefined ? "latest" : "earlier");
    } catch (error) {
        if (active === view && !lifecycle.signal.aborted) {
            notice.textContent = error.message;
        }
    } finally {
        view.loading = false;
        if (active === view) {
            earlier.disabled = false;
        }
    }
}

async function openChannel(channel) {
    const view = {channel, messages: new Map(), atStart: false, loading: false};
    active = view;
    for (const button of channels.querySelectorAll(".channel")) {
        button.setAttribute("aria-current", String(Number(button.dataset.channel) === channel.stream_id));
    }
    channelName.textContent = channel.name;
    notice.textContent = "Loading messages…";
    sendStatus.textContent = "";
    messages.replaceChildren();
    composer.hidden = false;
    earlier.hidden = true;
    await loadPage(view);
}

function showIncoming(item) {
    const view = active;
    if (!view || item.type !== "stream" || item.stream_id !== view.channel.stream_id
        || view.messages.has(item.id)) {
        return;
    }
    view.messages.set(item.id, item);
    notice.textContent = "";
    render(view, "incoming");
}

async function listen() {
    while (!lifecycle.signal.aborted) {
        try {
            if (queue === undefined) {
                const state = await request("/json/register", {
                    method: "POST",
                    form: {
                        event_types: JSON.stringify(["message", "heartbeat"]),
                        fetch_event_types: "[]",
                        apply_markdown: false,
                    },
                });
                queue = {id: state.queue_id, cursor: state.last_event_id};
                if (active) {
                    await openChannel(active.channel);
                }
            }
            connection.textContent = "Live";
            const {events} = await request("/json/events", {
                query: {queue_id: queue.id, last_event_id: queue.cursor},
            });
            for (const event of events) {
                if (event.type === "message") {
                    showIncoming(event.message);
                }
                queue.cursor = event.id;
            }
        } catch (error) {
            if (lifecycle.signal.aborted) {
                break;
            }
            if (error.code === "BAD_EVENT_QUEUE_ID") {
                queue = undefined;
            }
            connection.textContent = "Reconnecting…";
            await new Promise((resolve) => setTimeout(resolve, 2000));
        }
    }
}

channels.addEventListener("click", (event) => {
    const button = event.target.closest(".channel");
    const channel = channelList.get(Number(button?.dataset.channel));
    if (channel && active?.channel !== channel) {
        void openChannel(channel);
    }
});

earlier.addEventListener("click", () => {
    if (active && !active.loading && !active.atStart && active.messages.size) {
        let first = Infinity;
        for (const id of active.messages.keys()) {
            first = Math.min(first, id);
        }
        void loadPage(active, first);
    }
});

composer.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (!active || send.disabled) {
        return;
    }
    const view = active;
    const content = message.value;
    const subject = topic.value;
    send.disabled = true;
    sendStatus.textContent = "Sending…";
    try {
        const {id} = await request("/json/messages", {
            method: "POST",
            form: {type: "channel", to: view.channel.stream_id, topic: subject, content},
        });
        if (message.value === content && topic.value === subject) {
            message.value = "";
        }
        if (active === view) {
            sendStatus.textContent = "Message sent.";
        }
        // Confirm the write independently of notification delivery.
        void request(`/json/messages/${id}`, {query: {apply_markdown: false}})
            .then(({message: sent}) => showIncoming(sent))
            .catch(() => {});
    } catch (error) {
        if (active === view) {
            sendStatus.textContent = error.message;
        }
    } finally {
        send.disabled = false;
    }
});

async function loadChannels() {
    try {
        const {streams} = await request("/json/streams", {query: {include_public: false}});
        for (const channel of streams) {
            channelList.set(channel.stream_id, channel);
            const row = document.createElement("li");
            const button = document.createElement("button");
            button.type = "button";
            button.className = "channel";
            button.textContent = channel.name;
            button.dataset.channel = channel.stream_id;
            row.append(button);
            channels.append(row);
        }
        if (streams.length) {
            await openChannel(streams[0]);
        } else {
            notice.textContent = "You are not subscribed to a channel.";
        }
    } catch (error) {
        notice.textContent = error.message;
    }
}

window.addEventListener("pagehide", () => {
    lifecycle.abort();
    if (queue) {
        void request("/json/events", {
            method: "DELETE",
            form: {queue_id: queue.id},
            signal: null,
        }).catch(() => {});
    }
});
window.addEventListener("pageshow", ({persisted}) => {
    if (persisted && lifecycle.signal.aborted) {
        window.location.reload();
    }
});

void loadChannels();
void listen();
