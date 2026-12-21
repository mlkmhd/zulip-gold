pub(crate) fn prompt(
    message_count: i64,
    channel: Option<&str>,
    topic: Option<&str>,
) -> (String, String) {
    let mut intro =
        String::from("The following is a chat conversation in the Zulip team chat app.");
    if let Some(channel) = channel.filter(|name| !name.is_empty()) {
        intro.push_str(" channel: ");
        intro.push_str(channel);
    }
    if let Some(topic) = topic.filter(|name| !name.is_empty()) {
        intro.push_str(", topic: ");
        intro.push_str(topic);
    }

    let sentences = 6.min(4 + (message_count.saturating_sub(10)) / 10);
    let prompt = format!(
        "Succinctly summarize this conversation based only on the information provided, \
         in up to {sentences} sentences, for someone who is familiar with the context. \
         Mention key conclusions and actions, if any. Refer to specific people as appropriate. \
         Don't use an intro phrase. You can use Zulip's CommonMark based formatting."
    );
    (intro, prompt)
}

pub(crate) fn credits(
    prompt_tokens: i64,
    completion_tokens: i64,
    input_cost: i64,
    output_cost: i64,
) -> Option<i64> {
    prompt_tokens
        .checked_mul(input_cost)?
        .checked_add(completion_tokens.checked_mul(output_cost)?)
}
