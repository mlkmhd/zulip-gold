pub(crate) fn queue_name(shard: u32, shards: u32) -> String {
    if shards == 1 {
        "user_activity".to_owned()
    } else {
        format!("user_activity_shard{}", shard + 1)
    }
}
