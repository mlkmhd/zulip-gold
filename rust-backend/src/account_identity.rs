pub fn standard_domain(domain: &str) -> bool {
    domain.contains('.')
        && domain.split('.').all(|word| {
            !word.is_empty()
                && word.len() <= 63
                && !word.starts_with('-')
                && !word.ends_with('-')
                && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub fn standard_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let valid_local = local.split('.').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b))
    });
    email.len() <= 320 && valid_local && standard_domain(domain)
}
