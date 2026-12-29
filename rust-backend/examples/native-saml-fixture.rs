use std::{env, error::Error, fs, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use samael::prelude::*;
use url::Url;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let directory = args.next().ok_or("Expected the fixture directory")?;
    let metadata = args
        .next()
        .ok_or("Expected the service provider metadata path")?;
    let redirect = args.next().ok_or("Expected the sign-in redirect URL")?;
    let email = args.next().ok_or("Expected the fixture email")?;
    let subject = args.next().unwrap_or_else(|| "native-saml-subject".into());
    let name = args.next();
    if args.next().is_some() {
        return Err("Unexpected fixture argument".into());
    }
    let directory = Path::new(&directory);
    let metadata = SpMetadata::from_xml(&fs::read_to_string(metadata)?)?;
    let key = PrivateKey::from_pem(&fs::read(directory.join("key.pem"))?)?;
    let certificate = Certificate::from_pem(&fs::read(directory.join("cert.pem"))?)?;
    let idp = IdentityProvider::new(SigningCredentials::new(key, certificate)?);
    let redirect = Url::parse(&redirect)?;
    let request =
        UnverifiedAuthnRequest::from_redirect_query(redirect.query().ok_or("No SAML request")?)?;
    let destination = "https://saml-provider.example.test/sso";
    let request = if redirect
        .query_pairs()
        .any(|(parameter, _)| parameter == "Signature")
    {
        request.verify_and_validate(&metadata, destination)?
    } else {
        request.validate_unsigned(&metadata, destination)?
    };
    if request.acs_binding() != Binding::HttpPost.uri() {
        return Err("Expected a POST response".into());
    }
    let mut attributes = vec![
        ResponseAttribute::new("fixture-email", &email),
        ResponseAttribute::new("fixture-id", &subject),
    ];
    if let Some(name) = &name {
        attributes.push(ResponseAttribute::new("fixture-name", name));
    }
    let params =
        AuthnResponseParams::for_request("https://saml-provider.example.test", &request, &email)
            .attributes(&attributes);
    print!("{}", STANDARD.encode(idp.sign_authn_response(&params)?));
    Ok(())
}
