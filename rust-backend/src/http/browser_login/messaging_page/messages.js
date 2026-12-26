const channels = document.querySelector("#channels");
const directInbox = document.querySelector("#direct-inbox");
const conversationName = document.querySelector("#conversation-name");
const connection = document.querySelector("#connection");
const notice = document.querySelector("#notice");
const history = document.querySelector("#native-message-history");
const messages = document.querySelector("#messages");
const earlier = document.querySelector("#earlier");
const composer = document.querySelector("#composer");
const topicLabel = document.querySelector("#topic-label");
const topic = document.querySelector("#topic");
const message = document.querySelector("#message");
const send = composer.querySelector(".send");
const sendStatus = document.querySelector("#send-status");
const csrf = document.querySelector("#sign-out").elements.csrfmiddlewaretoken.value;
const userId = Number(document.body.dataset.userId);
const messageEdits = document.body.dataset.messageEdits === "true";
const messageDeletes = document.body.dataset.messageDeletes === "true";

const lifecycle = new AbortController();
const channelList = new Map();
const drafts = new Map();
const inbox = {
    kind: "inbox",
    key: "inbox",
    name: "Direct messages",
    narrow: {operator: "is", operand: "dm"},
};
let active;
let queue;

async function request(path, {query, form, method = "GET", signal = lifecycle.signal} = {}) {
    const url = new URL(path, window.location.origin);
    url.search = new URLSearchParams(query);
    const headers = {Accept: "application/json", "X-Requested-With": "XMLHttpRequest"};
    if (method !== "GET") {
        headers["X-CSRFToken"] = csrf;
    }
    const response = await fetch(url, {
        method,
        headers,
        signal,
        body: form === undefined ? undefined : new URLSearchParams(form),
        keepalive: method === "DELETE" && path === "/json/events",
    });
    if (response.status === 401) {
        window.location.assign("/login/");
    }
    let data;
    try {
        data = await response.json();
    } catch {
        // A non-JSON response uses the generic request error.
    }
    if (!response.ok || data?.result !== "success") {
        const error = new Error(data?.msg || "The server could not complete the request.");
        error.code = data?.code;
        throw error;
    }
    return data;
}

function directConversation(item) {
    if (
        item?.type !== "private" ||
        !Array.isArray(item.display_recipient) ||
        item.display_recipient.every(({id}) => id !== userId)
    ) {
        return undefined;
    }
    return conversationFor(item.display_recipient);
}

function conversationFor(recipients) {
    const peers = recipients
        .filter(({id}) => id !== userId)
        .toSorted((left, right) => left.id - right.id);
    const ids = peers.length > 0 ? peers.map(({id}) => id) : [userId];
    return {
        kind: "direct",
        key: `direct:${ids.join(",")}`,
        name: peers.length > 0 ? peers.map(({full_name}) => full_name).join(", ") : "Notes to self",
        narrow: {operator: "dm", operand: ids},
    };
}

function displayMessage(item, view) {
    const entry = document.createElement("li");
    entry.className = "message";
    entry.dataset.messageId = item.id;
    const metadata = document.createElement("div");
    metadata.className = "message-meta";

    if (item.type === "stream") {
        const topic_name = item.topic ?? item.subject;
        const topicElement = document.createElement("span");
        topicElement.className = "message-topic";
        topicElement.textContent = topic_name || "No topic";
        metadata.append(topicElement);
    } else if (view.conversation.kind === "inbox") {
        const direct = directConversation(item);
        if (direct) {
            const button = document.createElement("button");
            button.type = "button";
            button.className = "open-direct";
            button.textContent = direct.name;
            button.setAttribute("aria-label", `Open conversation: ${direct.name}`);
            metadata.append(button);
        }
    }
    const sender = document.createElement("strong");
    sender.textContent = item.sender_full_name;
    const date = document.createElement("time");
    date.className = "message-time";
    const timestamp = new Date(item.timestamp * 1000);
    date.dateTime = timestamp.toISOString();
    date.textContent = timestamp.toLocaleString(undefined, {
        dateStyle: "medium",
        timeStyle: "short",
    });
    metadata.append(sender, date);
    if (item.last_edit_timestamp !== undefined) {
        const edited = document.createElement("span");
        edited.className = "message-time";
        edited.textContent = "Edited";
        metadata.append(edited);
    }
    if (messageEdits && item.type === "private" && item.sender_id === userId) {
        const edit = document.createElement("button");
        edit.type = "button";
        edit.className = "edit-message";
        edit.textContent = "Edit";
        edit.setAttribute("aria-label", "Edit direct message");
        metadata.append(edit);
    }
    if (messageDeletes && item.sender_id === userId) {
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "delete-message";
        remove.textContent = "Delete";
        remove.setAttribute("aria-label", "Delete message");
        metadata.append(remove);
    }

    const body = document.createElement("p");
    body.className = "message-body";
    body.textContent = item.content;
    entry.append(metadata, body);
    return entry;
}

function render(view, scroll) {
    const nearEnd = history.scrollHeight - history.scrollTop - history.clientHeight < 64;
    const previousHeight = history.scrollHeight;
    const ordered = view.messages
        .values()
        .toArray()
        .toSorted((left, right) => left.id - right.id);
    messages.replaceChildren(...ordered.map((item) => displayMessage(item, view)));
    earlier.hidden = view.atStart || view.oldest === undefined;
    earlier.disabled = view.loading;
    if (scroll === "earlier") {
        history.scrollTop += history.scrollHeight - previousHeight;
    } else if (scroll === "latest" || nearEnd) {
        history.scrollTop = history.scrollHeight;
    }
}

function showEmptyHistory(view) {
    const empty =
        view.conversation.kind === "channel"
            ? "No messages in this channel yet."
            : "No direct messages yet.";
    notice.textContent = view.messages.size === 0 && view.atStart ? empty : "";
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
                narrow: JSON.stringify([view.conversation.narrow]),
            },
        });
        if (active !== view) {
            return;
        }
        for (const item of page.messages) {
            view.oldest = Math.min(view.oldest ?? Infinity, item.id);
            if (!view.removed.has(item.id)) {
                view.messages.set(item.id, item);
            }
        }
        view.atStart = page.found_oldest;
        showEmptyHistory(view);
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

async function openConversation(conversation, refresh = false) {
    if (!refresh && active?.conversation.key === conversation.key) {
        return;
    }
    const view = {
        conversation,
        messages: new Map(),
        removed: new Set(),
        atStart: false,
        loading: false,
    };
    active = view;
    for (const button of channels.querySelectorAll(".channel")) {
        button.setAttribute(
            "aria-current",
            String(conversation.key === `channel:${button.dataset.channel}`),
        );
    }
    directInbox.setAttribute("aria-current", String(conversation.kind !== "channel"));
    conversationName.textContent = conversation.name;
    notice.textContent = "Loading messages…";
    sendStatus.textContent = "";
    messages.replaceChildren();
    composer.hidden = conversation.kind === "inbox";
    topicLabel.hidden = topic.hidden = conversation.kind !== "channel";
    topic.required = conversation.kind === "channel";
    const draft = drafts.get(conversation.key);
    topic.value = draft?.topic ?? "";
    message.value = draft?.content ?? "";
    earlier.hidden = true;
    await loadPage(view);
}

function showIncoming(item, updated = false) {
    const view = active;
    if (!view || view.removed.has(item.id) || view.messages.has(item.id) !== updated) {
        return;
    }
    const {conversation} = view;
    const key =
        item.type === "stream" ? `channel:${item.stream_id}` : directConversation(item)?.key;
    const matches =
        conversation.kind === "inbox" ? item.type === "private" : conversation.key === key;
    if (!matches) {
        return;
    }
    view.messages.set(item.id, item);
    notice.textContent = "";
    render(view, "incoming");
}

function removeMessages(ids) {
    const view = active;
    if (!view) {
        return;
    }
    let changed = false;
    for (const id of ids) {
        if (view.loading || view.messages.has(id)) {
            view.removed.add(id);
        }
        if (view.messages.delete(id)) {
            changed = true;
        }
    }
    if (changed) {
        showEmptyHistory(view);
        render(view, "incoming");
    }
}

async function listen() {
    while (!lifecycle.signal.aborted) {
        try {
            if (queue === undefined) {
                const types = ["message", "heartbeat"];
                if (messageEdits) {
                    types.push("update_message");
                }
                if (messageDeletes) {
                    types.push("delete_message");
                }
                const state = await request("/json/register", {
                    method: "POST",
                    form: {
                        event_types: JSON.stringify(types),
                        fetch_event_types: "[]",
                        apply_markdown: false,
                    },
                });
                queue = {id: state.queue_id, cursor: state.last_event_id};
                if (active) {
                    await openConversation(active.conversation, true);
                }
            }
            connection.textContent = "Live";
            const {events} = await request("/json/events", {
                query: {queue_id: queue.id, last_event_id: queue.cursor},
            });
            for (const event of events) {
                switch (event.type) {
                    case "message":
                        showIncoming(event.message);
                        break;
                    case "update_message":
                        showIncoming(event.message, true);
                        break;
                    case "delete_message":
                        removeMessages(event.message_ids);
                        break;
                    default:
                        break;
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
    if (channel) {
        void openConversation(channel);
    }
});

directInbox.addEventListener("click", () => {
    void openConversation(inbox);
});

function configureRecipientPicker() {
    const trigger = document.querySelector("#new-direct");
    const dialog = document.querySelector("#recipient-dialog");
    const picker = document.querySelector("#recipient-picker");
    const search = document.querySelector("#recipient-search");
    const results = document.querySelector("#recipient-results");
    const selection = document.querySelector("#recipient-selection");
    const status = document.querySelector("#recipient-status");
    const confirm = document.querySelector("#recipient-open");
    const candidates = new Map();
    const selected = new Map();
    let pending;
    let timer;

    function name(person) {
        return person.id === userId ? `${person.full_name} (you)` : person.full_name;
    }

    function recipientButton(person, className) {
        const row = document.createElement("li");
        const button = document.createElement("button");
        button.type = "button";
        button.className = className;
        button.dataset.recipient = person.id;
        button.textContent = name(person);
        row.append(button);
        return {row, button};
    }

    function updateSelection() {
        selection.replaceChildren(
            ...selected.values().map((person) => {
                const {row, button} = recipientButton(person, "recipient-remove");
                button.setAttribute("aria-label", `Remove ${name(person)}`);
                button.append(" ×");
                return row;
            }),
        );
        selection.hidden = selected.size === 0;
        confirm.disabled = selected.size === 0;
        for (const button of results.querySelectorAll(".recipient-option")) {
            button.setAttribute(
                "aria-pressed",
                String(selected.has(Number(button.dataset.recipient))),
            );
        }
    }

    function cancelSearch() {
        clearTimeout(timer);
        pending?.abort();
        pending = undefined;
    }

    async function searchRecipients() {
        const controller = new AbortController();
        pending = controller;
        status.textContent = "Searching…";
        try {
            const {recipients} = await request("/json/direct-message-recipients", {
                query: {query: search.value},
                signal: controller.signal,
            });
            if (controller.signal.aborted) {
                return;
            }
            results.replaceChildren(
                ...recipients.map((person) => {
                    candidates.set(person.id, person);
                    const {row, button} = recipientButton(person, "recipient-option");
                    button.setAttribute("aria-pressed", String(selected.has(person.id)));
                    return row;
                }),
            );
            status.textContent = recipients.length > 0 ? "" : "No matching recipients.";
        } catch (error) {
            if (!controller.signal.aborted) {
                status.textContent = error.message;
            }
        }
    }

    trigger.addEventListener("click", () => {
        search.value = "";
        results.replaceChildren();
        candidates.clear();
        selected.clear();
        updateSelection();
        dialog.showModal();
        void searchRecipients();
    });

    search.addEventListener("input", () => {
        cancelSearch();
        candidates.clear();
        results.replaceChildren();
        status.textContent = "";
        timer = setTimeout(searchRecipients, 180);
    });

    results.addEventListener("click", (event) => {
        const button = event.target.closest(".recipient-option");
        const person = candidates.get(Number(button?.dataset.recipient));
        if (!person) {
            return;
        }
        if (!selected.delete(person.id)) {
            if (person.id === userId) {
                selected.clear();
            } else {
                selected.delete(userId);
            }
            selected.set(person.id, person);
        }
        updateSelection();
    });

    selection.addEventListener("click", (event) => {
        const button = event.target.closest(".recipient-remove");
        if (button) {
            selected.delete(Number(button.dataset.recipient));
            updateSelection();
            search.focus();
        }
    });

    picker.addEventListener("submit", (event) => {
        event.preventDefault();
        if (selected.size === 0) {
            return;
        }
        dialog.close();
        void openConversation(conversationFor(selected.values().toArray()));
        message.focus();
    });
    document.querySelector("#recipient-cancel").addEventListener("click", () => dialog.close());
    dialog.addEventListener("close", cancelSearch);
    lifecycle.signal.addEventListener("abort", cancelSearch);
}

configureRecipientPicker();

async function refreshMessage(id, edited = false) {
    try {
        const {message: updated} = await request(`/json/messages/${id}`, {
            query: {apply_markdown: false},
        });
        showIncoming(updated, edited);
    } catch {
        // The event stream may still deliver the message after a failed refresh.
    }
}

function configureMessageEditor() {
    const dialog = document.querySelector("#edit-dialog");
    const form = document.querySelector("#edit-form");
    const content = document.querySelector("#edit-content");
    const status = document.querySelector("#edit-status");
    const save = document.querySelector("#save-edit");
    const cancel = document.querySelector("#edit-cancel");
    let original;

    messages.addEventListener("click", (event) => {
        const button = event.target.closest(".edit-message");
        if (button) {
            original = active.messages.get(Number(button.closest(".message").dataset.messageId));
            content.value = original.content;
            status.textContent = "";
            dialog.showModal();
        }
    });
    cancel.addEventListener("click", () => dialog.close());
    dialog.addEventListener("cancel", (event) => {
        if (save.disabled) {
            event.preventDefault();
        }
    });
    form.addEventListener("submit", async (event) => {
        event.preventDefault();
        if (save.disabled) {
            return;
        }
        const path = `/json/messages/${original.id}`;
        const nextContent = content.value;
        if (!nextContent.trim()) {
            status.textContent = "Enter a message.";
            return;
        }
        save.disabled = cancel.disabled = true;
        status.textContent = "Saving…";
        try {
            const digest = await crypto.subtle.digest(
                "SHA-256",
                new TextEncoder().encode(original.content),
            );
            const previous = Array.from(new Uint8Array(digest), (byte) =>
                byte.toString(16).padStart(2, "0"),
            ).join("");
            await request(path, {
                method: "PATCH",
                form: {content: nextContent, prev_content_sha256: previous},
            });
            dialog.close();
            void refreshMessage(original.id, true);
        } catch (error) {
            status.textContent = error.message;
        } finally {
            save.disabled = cancel.disabled = false;
        }
    });
}

if (messageEdits) {
    configureMessageEditor();
}

function configureMessageDeletion() {
    const dialog = document.querySelector("#delete-dialog");
    const form = document.querySelector("#delete-form");
    const preview = document.querySelector("#delete-preview");
    const status = document.querySelector("#delete-status");
    const confirm = document.querySelector("#delete-confirm");
    const cancel = document.querySelector("#delete-cancel");
    let target;

    messages.addEventListener("click", (event) => {
        const button = event.target.closest(".delete-message");
        if (button) {
            target = active.messages.get(Number(button.closest(".message").dataset.messageId));
            preview.textContent = target.content;
            status.textContent = "";
            dialog.showModal();
        }
    });
    cancel.addEventListener("click", () => dialog.close());
    dialog.addEventListener("cancel", (event) => {
        if (confirm.disabled) {
            event.preventDefault();
        }
    });
    form.addEventListener("submit", async (event) => {
        event.preventDefault();
        if (confirm.disabled) {
            return;
        }
        const {id} = target;
        confirm.disabled = cancel.disabled = true;
        status.textContent = "Deleting…";
        try {
            await request(`/json/messages/${id}`, {method: "DELETE"});
            dialog.close();
            removeMessages([id]);
            conversationName.focus();
        } catch (error) {
            status.textContent = error.message;
        } finally {
            confirm.disabled = cancel.disabled = false;
        }
    });
}

if (messageDeletes) {
    configureMessageDeletion();
}

messages.addEventListener("click", (event) => {
    const button = event.target.closest(".open-direct");
    if (button && active?.conversation.kind === "inbox") {
        const item = active.messages.get(Number(button.closest(".message").dataset.messageId));
        const direct = directConversation(item);
        if (direct) {
            void openConversation(direct);
            conversationName.focus();
        }
    }
});

earlier.addEventListener("click", () => {
    if (active && !active.loading && !active.atStart && active.oldest !== undefined) {
        void loadPage(active, active.oldest);
    }
});

composer.addEventListener("input", () => {
    drafts.set(active.conversation.key, {topic: topic.value, content: message.value});
});

composer.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (!active || active.conversation.kind === "inbox" || send.disabled) {
        return;
    }
    const view = active;
    const {conversation} = view;
    const content = message.value;
    const topicName = topic.value;
    send.disabled = true;
    sendStatus.textContent = "Sending…";
    try {
        const {id} = await request("/json/messages", {
            method: "POST",
            form:
                conversation.kind === "channel"
                    ? {type: "channel", to: conversation.narrow.operand, topic: topicName, content}
                    : {type: "direct", to: JSON.stringify(conversation.narrow.operand), content},
        });
        const draft = drafts.get(conversation.key);
        if (draft?.content === content && draft.topic === topicName) {
            draft.content = "";
            if (active.conversation.key === conversation.key) {
                message.value = "";
            }
        }
        if (active === view) {
            sendStatus.textContent = "Message sent.";
        }
        // Confirm the write independently of notification delivery.
        void refreshMessage(id);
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
            channelList.set(channel.stream_id, {
                kind: "channel",
                key: `channel:${channel.stream_id}`,
                name: channel.name,
                narrow: {operator: "channel", operand: channel.stream_id},
            });
            const row = document.createElement("li");
            const button = document.createElement("button");
            button.type = "button";
            button.className = "channel";
            button.textContent = channel.name;
            button.dataset.channel = channel.stream_id;
            row.append(button);
            channels.append(row);
        }
        if (!active) {
            await openConversation(channelList.values().next().value ?? inbox);
        }
    } catch (error) {
        notice.textContent = error.message;
    }
}

window.addEventListener("pagehide", async () => {
    lifecycle.abort();
    if (queue) {
        try {
            await request("/json/events", {
                method: "DELETE",
                form: {queue_id: queue.id},
                signal: null,
            });
        } catch {
            // An undelivered cleanup request leaves the queue to expire.
        }
    }
});
window.addEventListener("pageshow", ({persisted}) => {
    if (persisted && lifecycle.signal.aborted) {
        window.location.reload();
    }
});

void loadChannels();
void listen();

export {};
