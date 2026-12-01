//! Public subdomain response handling, not registered in the HTTP router.

use std::{error::Error, path::Path};

use axum::http::{HeaderMap, Method, Response, StatusCode, header};
use serde::Serialize;
use tokio_postgres::Client;

use super::locale::Locales;
use crate::realm_subdomain::{Availability, ReservationInputs, read_availability};

pub struct SubdomainResponses(Locales);

#[derive(Serialize)]
struct Payload<'a> {
    result: &'static str,
    msg: &'a str,
}

impl SubdomainResponses {
    pub fn from_catalogs(directory: &Path) -> Result<Self, Box<dyn Error>> {
        Locales::load(directory).map(Self)
    }

    pub async fn read(
        &self,
        client: &Client,
        method: &Method,
        headers: &HeaderMap,
        name: &str,
        inputs: &ReservationInputs<'_>,
    ) -> Result<Response<Vec<u8>>, tokio_postgres::Error> {
        let language = Locales::for_request(headers);
        let response = Response::builder()
            .header(header::CONTENT_LANGUAGE, language)
            .header(header::VARY, "Accept-Language, Cookie");
        if !matches!(*method, Method::GET | Method::HEAD) {
            return Ok(response
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::CONTENT_LENGTH, "0")
                .header(header::ALLOW, "GET, HEAD")
                .body(Vec::new())
                .expect("static response fields"));
        }
        let outcome = read_availability(client, name, false, inputs).await?;
        let source = match outcome {
            Availability::Available => "available",
            Availability::Unavailable => {
                "Subdomain is already in use. Please choose a different one."
            }
            Availability::ExtremalDash => "Subdomain cannot start or end with a '-'.",
            Availability::BadCharacter => {
                "Subdomain can only have lowercase letters, numbers, and '-'s."
            }
            Availability::TooShort => "Subdomain needs to have length 3 or greater.",
            Availability::Reserved => "Subdomain reserved. Please choose a different one.",
        };
        let msg = if outcome == Availability::Available {
            source
        } else {
            self.0.gettext(language, source)
        };
        let mut body = serde_json::to_vec(&Payload {
            result: "success",
            msg,
        })
        .expect("string payload is serializable");
        body.push(b'\n');
        let body_len = body.len();
        if *method == Method::HEAD {
            body.clear();
        }
        Ok(response
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, body_len)
            .body(body)
            .expect("valid response fields"))
    }
}
