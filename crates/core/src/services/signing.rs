//! What a party does through their personal link. These are public calls: the link token is the
//! credential, and parties who must identify themselves also carry a short-lived session token.

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{DateTime, Duration, Utc};
use opensign_crypto::{KeyPurpose, constant_time_eq, random_bytes};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::settings;
use crate::audit::{Entry, audit};
use crate::context::Ctx;
use crate::documents::attachments::{self, AttachmentRequest};
use crate::documents::logic;
use crate::documents::values::{self, Spec};
use crate::documents::{
    AuthMethod, DOCUMENT_COLUMNS, Delivery, DocumentRow, FIELD_COLUMNS, FieldKind, FieldRow, PartyRole, PartyRow, current_turn, fields,
    mask_identity, notify, parties, party_for_token, seal_identity, status,
};
use crate::error::{AppError, ErrorKind, Result, bad_request, conflict, too_many};
use crate::jobs::enqueue;
use crate::service::{Access, Meta, Service};
use crate::settings::{OrgSettings, SecuritySettings, SmsSettings};
use crate::storage::{FileRecord, NewFile, file_record, read_file, store_file};

pub(crate) const SESSION_MINUTES: i64 = 30;
const CODE_MINUTES: i64 = 10;
const CODE_ATTEMPTS: i32 = 5;
const CODES_PER_HOUR: i64 = 5;
const MAX_SIGNATURE_IMAGE: usize = 300 * 1024;
const MAX_UPLOADS_PER_REQUEST: i32 = 20;

pub(crate) fn invalid_link() -> AppError {
    AppError::new(ErrorKind::NotFound, "This signing link is not valid or has expired. Ask the sender for a new one.")
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SignerSession {
    p: Uuid,
    v: i32,
    a: AuthMethod,
    /// What the identification proved, as shown in the sealed document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    i: Option<String>,
    /// The same with nothing masked, encrypted: this token goes through the browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    n: Option<String>,
    /// The eID was asked for to sign, and showed what is being signed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    s: bool,
    /// The OpenSign user who signs their own document, signed in to the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    u: Option<Uuid>,
}

pub fn issue_session(ctx: &Ctx, party: &PartyRow, method: AuthMethod, identity: Option<String>, for_signing: bool) -> String {
    let shown = identity.as_deref().map(mask_identity);
    let n = identity.filter(|full| shown.as_deref() != Some(full.as_str())).map(|full| seal_identity(ctx.keys(), party.id, &full));
    ctx.keys().sign_token(
        "signer-session",
        &SignerSession { p: party.id, v: party.link_version, a: method, i: shown, n, s: for_signing, u: None },
        SESSION_MINUTES * 60,
        ctx.now.timestamp(),
    )
}

/// For self-signing: the sender's own sign-in to the app is their identification.
pub(crate) fn issue_account_session(ctx: &Ctx, party: &PartyRow, actor: &crate::context::Actor) -> String {
    let identity = format!("Signed in to OpenSign as {} <{}>", actor.name, actor.email);
    ctx.keys().sign_token(
        "signer-session",
        &SignerSession {
            p: party.id,
            v: party.link_version,
            a: AuthMethod::Standard,
            i: Some(identity),
            n: None,
            s: false,
            u: Some(actor.user_id),
        },
        SESSION_MINUTES * 60,
        ctx.now.timestamp(),
    )
}

fn session(ctx: &Ctx, party: &PartyRow, token: Option<&str>) -> Option<SignerSession> {
    let s: SignerSession = ctx.keys().verify_token("signer-session", token?, ctx.now.timestamp()).ok()?;
    (s.p == party.id && s.v == party.link_version).then_some(s)
}

/// An eID also satisfies an SMS code requirement; nothing weaker satisfies an eID.
pub(crate) fn satisfied(required: AuthMethod, session: Option<&SignerSession>) -> bool {
    match required {
        AuthMethod::None | AuthMethod::Standard => true,
        AuthMethod::SmsPin => session.is_some_and(|s| s.a != AuthMethod::None && s.a != AuthMethod::Standard),
        eid => session.is_some_and(|s| s.a == eid),
    }
}

/// Signing with an eID takes an identification made for signing: only that one showed the person
/// what they sign. An SMS code says nothing about the document, so any session will do.
pub(crate) fn satisfied_to_sign(required: AuthMethod, session: Option<&SignerSession>) -> bool {
    match required {
        AuthMethod::None | AuthMethod::Standard | AuthMethod::SmsPin => satisfied(required, session),
        eid => satisfied(eid, session) && session.is_some_and(|s| s.s),
    }
}

pub(crate) struct Resolved {
    pub party: PartyRow,
    pub document: DocumentRow,
    pub session: Option<SignerSession>,
}

pub(crate) async fn resolve(ctx: &Ctx, conn: &mut PgConnection, token: &str, session_token: Option<&str>) -> Result<Resolved> {
    let party = party_for_token(ctx.keys(), conn, token).await?.ok_or_else(invalid_link)?;
    if party.link_expires_at.is_some_and(|at| at < ctx.now) {
        return Err(invalid_link());
    }
    let document: DocumentRow = sqlx::query_as(&format!("select {DOCUMENT_COLUMNS} from documents d where id = $1"))
        .bind(party.document_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(invalid_link)?;
    match document.status.as_str() {
        status::PENDING | status::COMPLETED => {}
        status::DECLINED => return Err(conflict("This document was declined, so it will not be signed.")),
        status::CANCELED => return Err(conflict("The sender canceled this document.")),
        status::EXPIRED => return Err(conflict("This document has expired. Ask the sender to send it again.")),
        _ => return Err(invalid_link()),
    }
    let session = session(ctx, &party, session_token);
    Ok(Resolved { party, document, session })
}

/// `resolve` with the document row locked and everything read again after the lock, so two
/// responses from the same link (a double click, sign and decline) cannot both pass the checks.
async fn resolve_locked(ctx: &Ctx, conn: &mut PgConnection, token: &str, session_token: Option<&str>) -> Result<Resolved> {
    let first = resolve(ctx, conn, token, session_token).await?;
    sqlx::query("select 1 from documents where id = $1 for update").bind(first.document.id).execute(&mut *conn).await?;
    resolve(ctx, conn, token, session_token).await
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenInput {
    pub token: String,
    pub session: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignerDocument {
    pub id: Uuid,
    pub title: String,
    pub message: Option<String>,
    pub status: String,
    pub page_count: Option<i32>,
    pub organisation: String,
    pub brand_color: String,
    /// The organisation's logo, relative to the app.
    pub logo_url: Option<String>,
    /// The person who sent it; none when it was sent in the organisation's name only.
    pub sender: Option<String>,
    /// The sender's job title, when the sender gave one.
    pub sender_title: Option<String>,
    pub language: String,
}

/// A signature or approval the document already carries.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignedParty {
    pub name: String,
    pub company: Option<String>,
    pub role: String,
    pub signed_at: DateTime<Utc>,
    /// How they identified when they signed: `standard` (the link alone), `sms_pin`, `se_bankid`, `freja` or `broker`.
    pub method: String,
    /// This is the party viewing the page.
    pub you: bool,
    /// Their signature as a PNG, base64, when they drew it or typed it in a script the page cannot draw.
    pub image_png_base64: Option<String>,
    /// The name they typed, drawn in a script style when there is no image.
    pub typed_name: Option<String>,
    /// Their signature fields, where the page draws the signature read-only over the document.
    pub fields: Vec<SignatureSpot>,
}

/// Where a signature sits on a page, in fractions of the page like a field.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureSpot {
    pub page: i32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignerParty {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub company: Option<String>,
    pub role: String,
    pub status: String,
    pub signed_at: Option<DateTime<Utc>>,
    /// The party signs on the sender's device, which is handed over to them.
    pub in_person: bool,
    /// The party is the sender, signing their own document on their own device.
    pub is_sender: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignerView {
    pub document: SignerDocument,
    pub party: SignerParty,
    /// Set when the party must identify before seeing the document; nothing else is filled in.
    pub needs_authentication: Option<AuthMethod>,
    /// Set when the party must identify before signing.
    pub sign_authentication: Option<AuthMethod>,
    /// The party's own fields, the sender's prefilled text for context, and the fields of earlier
    /// parties that the conditions and formulas of these look at.
    pub fields: Vec<FieldRow>,
    pub your_turn: bool,
    pub can_download: bool,
    /// Files the party is asked to upload before signing.
    pub attachments: Vec<AttachmentRequest>,
    /// Sharing a read-only copy with the party's own AI agent; unset until they have identified.
    pub review: Option<super::review::ReviewLinkState>,
    /// Set for a link the sender hands over while embedded signing is on.
    pub embed: Option<EmbedView>,
    /// Who has signed or approved so far, in the order they did; empty until the party has identified.
    pub signatures: Vec<SignedParty>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmbedView {
    /// The sites that may show this page in a frame; events go to these origins only.
    pub origins: Vec<String>,
    /// Where to send the signer after they sign or decline, already checked against `origins`.
    pub redirect_url: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenInput {
    pub token: String,
    pub session: Option<String>,
    /// From the link's `redirect` parameter. Followed only when its site is allowed to embed.
    pub redirect_url: Option<String>,
}

/// What a party sees, without the parts that depend on their link and session.
pub(crate) async fn signer_view(
    ctx: &Ctx,
    conn: &mut PgConnection,
    document: &DocumentRow,
    party: &PartyRow,
    locked: bool,
) -> Result<SignerView> {
    let org: OrgSettings = settings(ctx, conn).await?;
    let owner: Option<(String, String)> = match document.owner_id {
        Some(id) => sqlx::query_as("select name, email from users where id = $1").bind(id).fetch_optional(&mut *conn).await?,
        None => None,
    };
    let in_person = party.delivery == Delivery::InPerson.as_str();
    let is_sender = in_person && owner.as_ref().is_some_and(|(_, email)| party.email.as_deref() == Some(email.as_str()));
    let organisation = if org.name.is_empty() { "OpenSign".to_string() } else { org.name.clone() };
    let sender = crate::documents::sender(conn, document, &organisation).await?;
    let signatures = if locked { Vec::new() } else { signed_parties(ctx, conn, document, party).await? };
    Ok(SignerView {
        document: SignerDocument {
            id: document.id,
            title: document.title.clone(),
            message: (!locked).then(|| document.message.clone()),
            status: document.status.clone(),
            page_count: (!locked).then_some(document.page_count).flatten(),
            organisation,
            brand_color: org.brand_color.clone(),
            logo_url: super::branding::logo_path(&org),
            sender_title: sender.as_ref().and_then(|s| s.title.clone()),
            sender: sender.map(|s| s.name),
            language: party.lang(document).code().to_string(),
        },
        party: SignerParty {
            id: party.id,
            name: party.name.clone(),
            email: party.email.clone(),
            company: party.company.clone(),
            role: party.role.clone(),
            status: party.status.clone(),
            signed_at: party.signed_at,
            in_person,
            is_sender,
        },
        needs_authentication: None,
        sign_authentication: None,
        fields: if locked {
            Vec::new()
        } else {
            let every = fields(conn, document.id).await?;
            let wanted: Vec<bool> = every.iter().map(|f| f.party_id == Some(party.id) || f.party_id.is_none()).collect();
            let needed = logic::needed(&every, &wanted);
            every.into_iter().zip(needed).filter_map(|(f, keep)| keep.then_some(f)).collect()
        },
        your_turn: false,
        can_download: false,
        attachments: if locked { Vec::new() } else { attachments::for_party(conn, party.id).await? },
        review: None,
        embed: None,
        signatures,
    })
}

async fn signed_parties(ctx: &Ctx, conn: &mut PgConnection, document: &DocumentRow, viewer: &PartyRow) -> Result<Vec<SignedParty>> {
    let every = fields(conn, document.id).await?;
    let outcomes = logic::evaluate_rows(&every, None);
    let mut signed = Vec::new();
    for p in crate::documents::parties(conn, document.id).await? {
        let Some(signed_at) = p.signed_at else { continue };
        let signature = p.signature.clone().unwrap_or_default();
        let image_png_base64 = match signature["imageFileId"].as_str().and_then(|id| Uuid::try_parse(id).ok()) {
            Some(id) => Some(B64.encode(read_file(&ctx.app.storage, ctx.keys(), &file_record(conn, id).await?).await?)),
            None => None,
        };
        let spots = every
            .iter()
            .zip(&outcomes)
            .filter(|(f, o)| o.visible && f.party_id == Some(p.id) && f.kind == FieldKind::Signature.as_str())
            .map(|(f, _)| SignatureSpot { page: f.page, x: f.x, y: f.y, width: f.width, height: f.height })
            .collect();
        signed.push(SignedParty {
            method: p
                .evidence
                .as_ref()
                .and_then(|e| e["auth"].as_str())
                .and_then(AuthMethod::parse)
                .unwrap_or(p.auth_to_sign())
                .as_str()
                .to_string(),
            typed_name: signature["typedName"].as_str().filter(|n| !n.trim().is_empty()).map(str::to_string),
            image_png_base64,
            fields: if p.role() == PartyRole::Signer { spots } else { Vec::new() },
            name: p.name.clone(),
            company: p.company.clone().filter(|c| !c.trim().is_empty()),
            role: p.role.clone(),
            signed_at,
            you: p.id == viewer.id,
        });
    }
    signed.sort_by_key(|p| p.signed_at);
    Ok(signed)
}

pub struct Open;

#[async_trait]
impl Service for Open {
    type Input = OpenInput;
    type Output = SignerView;
    const META: Meta = Meta::mutation("signing.open", "Open a signing link: the document, the party and their fields.", Access::Public);

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: OpenInput) -> Result<SignerView> {
        let Resolved { party, document, session } = resolve(ctx, conn, &input.token, input.session.as_deref()).await?;
        let locked = !satisfied(party.auth_to_view(), session.as_ref());
        let all = parties(conn, document.id).await?;
        let your_turn = document.status == status::PENDING && current_turn(&document, &all).contains(&party.id);
        let mut view = signer_view(ctx, conn, &document, &party, locked).await?;
        view.needs_authentication = locked.then(|| party.auth_to_view());
        view.sign_authentication = (!satisfied_to_sign(party.auth_to_sign(), session.as_ref())).then(|| party.auth_to_sign());
        view.your_turn = your_turn;
        view.can_download = !locked && document.status == status::COMPLETED;
        view.review = if locked { None } else { Some(super::review::state(ctx, conn, &document, &party).await?) };
        let security: SecuritySettings = settings(ctx, conn).await?;
        let origins = security.embed_origins();
        if party.delivery == Delivery::Link.as_str() && !origins.is_empty() {
            let redirect_url = input.redirect_url.filter(|u| security.allows_redirect(u));
            view.embed = Some(EmbedView { origins, redirect_url });
        }
        if !locked && party.viewed_at.is_none() && document.status == status::PENDING {
            sqlx::query("update parties set viewed_at = $2, status = case when status in ('waiting', 'notified') then 'viewed' else status end, updated_at = now() where id = $1")
                .bind(party.id)
                .bind(ctx.now)
                .execute(&mut *conn)
                .await?;
            audit(
                ctx,
                conn,
                Entry::new("party.viewed", "document", document.id).metadata(json!({ "party": party.id, "name": party.name })),
            )
            .await?;
            notify::emit(
                conn,
                "document.viewed",
                json!({ "documentId": document.id, "externalId": document.external_id, "partyId": party.id, "name": party.name }),
            )
            .await?;
        }
        Ok(view)
    }
}

pub fn sms_code_hash(ctx: &Ctx, challenge: Uuid, code: &str) -> String {
    hex::encode(ctx.keys().mac(KeyPurpose::TokenMac, format!("sms-code:{challenge}:{code}").as_bytes()))
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeSent {
    /// The last digits of the number the code went to.
    pub phone_hint: String,
    pub expires_at: DateTime<Utc>,
}

pub struct RequestCode;

#[async_trait]
impl Service for RequestCode {
    type Input = TokenInput;
    type Output = CodeSent;
    const META: Meta =
        Meta::mutation("signing.request_code", "Send a one-time code by SMS to the party's phone.", Access::Public).without_transaction();

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: TokenInput) -> Result<CodeSent> {
        let Resolved { party, document, .. } = resolve(ctx, conn, &input.token, None).await?;
        if party.auth_to_view() != AuthMethod::SmsPin && party.auth_to_sign() != AuthMethod::SmsPin {
            return Err(bad_request("This party does not use SMS codes"));
        }
        let phone = party.phone.clone().ok_or_else(|| bad_request("There is no phone number for you. Ask the sender to add one."))?;
        let org: OrgSettings = settings(ctx, conn).await?;
        let sms: SmsSettings = settings(ctx, conn).await?;
        let id = Uuid::now_v7();
        let code = format!("{:06}", u32::from_be_bytes(random_bytes::<4>()) % 1_000_000);
        let expires_at = ctx.now + Duration::minutes(CODE_MINUTES);
        // Committed before the SMS goes out, so a slow provider holds no lock.
        let mut tx = conn.begin().await?;
        sqlx::query("select 1 from parties where id = $1 for update").bind(party.id).execute(&mut *tx).await?;
        let recent: i64 = sqlx::query_scalar("select count(*) from sms_challenges where party_id = $1 and created_at > $2")
            .bind(party.id)
            .bind(ctx.now - Duration::hours(1))
            .fetch_one(&mut *tx)
            .await?;
        if recent >= CODES_PER_HOUR {
            return Err(too_many("Too many codes requested. Try again in an hour."));
        }
        let share_link = document.metadata["shareLink"].as_str().and_then(|s| Uuid::parse_str(s).ok());
        let spent = crate::sms::reserve(&mut tx, &sms, &phone, share_link, ctx.now).await?;
        sqlx::query("update sms_challenges set expires_at = least(expires_at, $2) where party_id = $1 and verified_at is null")
            .bind(party.id)
            .bind(ctx.now)
            .execute(&mut *tx)
            .await?;
        sqlx::query("insert into sms_challenges (id, party_id, purpose, code_hash, expires_at) values ($1, $2, 'auth', $3, $4)")
            .bind(id)
            .bind(party.id)
            .bind(sms_code_hash(ctx, id, &code))
            .bind(expires_at)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let org_name = if org.name.is_empty() { "OpenSign" } else { org.name.as_str() };
        if let Err(e) = crate::sms::send(&ctx.app, &sms, &phone, &party.lang(&document).code_sms(&code, &document.title, org_name)).await {
            sqlx::query("delete from sms_challenges where id = $1").bind(id).execute(&mut *conn).await?;
            crate::sms::release(conn, spent).await?;
            return Err(e);
        }
        audit(ctx, conn, Entry::new("party.code_sent", "document", document.id).metadata(json!({ "party": party.id, "name": party.name })))
            .await?;
        let hint: String = phone.chars().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect();
        Ok(CodeSent { phone_hint: format!("\u{2022}\u{2022}\u{2022}{hint}"), expires_at })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VerifyCodeInput {
    pub token: String,
    pub code: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignerSessionOutput {
    /// Pass this as `session` with the next calls.
    pub session: String,
    pub expires_at: DateTime<Utc>,
}

pub struct VerifyCode;

#[async_trait]
impl Service for VerifyCode {
    type Input = VerifyCodeInput;
    type Output = SignerSessionOutput;
    const META: Meta =
        Meta::mutation("signing.verify_code", "Check the SMS code and start a short signer session.", Access::Public).without_transaction();

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: VerifyCodeInput) -> Result<SignerSessionOutput> {
        let Resolved { party, document, .. } = resolve(ctx, conn, &input.token, None).await?;
        let wrong = || bad_request("That code is not right, or it has expired. Request a new one.");
        let challenge: Option<(Uuid, String)> = sqlx::query_as(
            "update sms_challenges set attempts = attempts + 1 where id = (
               select id from sms_challenges where party_id = $1 and verified_at is null and expires_at > $2 and attempts < $3 order by created_at desc limit 1)
               and attempts < $3
             returning id, code_hash",
        )
        .bind(party.id)
        .bind(ctx.now)
        .bind(CODE_ATTEMPTS)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((id, hash)) = challenge else { return Err(wrong()) };
        let code: String = input.code.chars().filter(char::is_ascii_digit).collect();
        if !constant_time_eq(sms_code_hash(ctx, id, &code).as_bytes(), hash.as_bytes()) {
            audit(
                ctx,
                conn,
                Entry::new("party.code_failed", "document", document.id).metadata(json!({ "party": party.id, "name": party.name })),
            )
            .await?;
            return Err(wrong());
        }
        sqlx::query("update sms_challenges set verified_at = $2 where id = $1").bind(id).bind(ctx.now).execute(&mut *conn).await?;
        audit(
            ctx,
            conn,
            Entry::new("party.authenticated", "document", document.id)
                .metadata(json!({ "party": party.id, "name": party.name, "method": "sms_pin" })),
        )
        .await?;
        let identity = party.phone.as_deref().map(|p| format!("SMS code to {p}"));
        Ok(SignerSessionOutput {
            session: issue_session(ctx, &party, AuthMethod::SmsPin, identity, false),
            expires_at: ctx.now + Duration::minutes(SESSION_MINUTES),
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldValue {
    pub field_id: Uuid,
    pub value: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignatureInput {
    /// The name as typed, drawn in a script style when there is no image.
    pub typed_name: Option<String>,
    /// A drawn signature as PNG, base64.
    pub image_png_base64: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInput {
    pub token: String,
    pub session: Option<String>,
    #[serde(default)]
    pub values: Vec<FieldValue>,
    pub signature: Option<SignatureInput>,
    /// The party confirmed they want to sign electronically.
    pub consent: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignOutput {
    /// Everyone has signed; the sealed document is on its way by email.
    pub completed: bool,
}

pub(crate) fn clean_value(value: &str) -> Result<String> {
    let value = value.trim();
    if value.chars().count() > 1000 || value.chars().any(|c| c.is_control() && c != '\n') {
        return Err(bad_request("A field value is too long or contains characters that are not allowed"));
    }
    Ok(value.to_string())
}

/// A drawn signature from the browser: base64 PNG, bounded, and checked to decode as an image.
pub(crate) fn signature_png(encoded: &str) -> Result<Vec<u8>> {
    if encoded.len() > MAX_SIGNATURE_IMAGE * 4 / 3 + 8 {
        return Err(bad_request("The signature image is too large"));
    }
    let encoded = encoded.trim().trim_start_matches("data:image/png;base64,");
    let png = B64.decode(encoded).map_err(|_| bad_request("The signature image is not valid base64"))?;
    opensign_pdf::check_signature_image(&png).map_err(|e| bad_request(e.to_string()))?;
    Ok(png)
}

async fn store_signature_image(ctx: &Ctx, conn: &mut PgConnection, encoded: &str) -> Result<FileRecord> {
    let png = signature_png(encoded)?;
    store_file(
        conn,
        &ctx.app.storage,
        ctx.keys(),
        NewFile { kind: "signature", name: "signature.png", content_type: "image/png", body: &png, uploaded_by: None },
    )
    .await
}

pub struct Sign;

#[async_trait]
impl Service for Sign {
    type Input = SignInput;
    type Output = SignOutput;
    const META: Meta = Meta::mutation("signing.sign", "Fill in the party's fields and sign or approve.", Access::Public);

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: SignInput) -> Result<SignOutput> {
        let Resolved { party, document, session } = resolve_locked(ctx, conn, &input.token, input.session.as_deref()).await?;
        if document.status != status::PENDING {
            return Err(conflict("This document is no longer waiting for signatures"));
        }
        if !party.must_act() {
            return Err(bad_request("You receive a copy of this document; there is nothing to sign"));
        }
        if party.signed_at.is_some() || party.declined_at.is_some() {
            return Err(conflict("You have already responded to this document"));
        }
        let all = parties(conn, document.id).await?;
        if !current_turn(&document, &all).contains(&party.id) {
            return Err(conflict("It is not your turn yet. You will get an email when it is."));
        }
        if !satisfied(party.auth_to_view(), session.as_ref()) || !satisfied_to_sign(party.auth_to_sign(), session.as_ref()) {
            return Err(AppError::new(ErrorKind::Unauthorized, "Identify yourself with {method} first")
                .params([("method", &party.auth_to_sign().label())]));
        }
        if !input.consent {
            return Err(bad_request("Confirm that you want to sign electronically"));
        }
        if let Some(missing) = attachments::for_party(conn, party.id).await?.into_iter().find(|r| r.required && r.file_id.is_none()) {
            if missing.kind == attachments::KIND_PHOTO {
                return Err(bad_request("Take a photo of yourself with your camera first"));
            }
            return Err(bad_request("Upload \u{201c}{label}\u{201d} first").params([("label", &missing.name)]));
        }

        let every = fields(conn, document.id).await?;
        let own: Vec<usize> = (0..every.len()).filter(|i| every[*i].party_id == Some(party.id)).collect();
        for v in &input.values {
            if !own.iter().any(|i| every[*i].id == v.field_id) {
                return Err(bad_request("A value was given for a field that is not yours"));
            }
        }
        let is_signer = party.role() == PartyRole::Signer;
        let typed_name =
            input.signature.as_ref().and_then(|s| s.typed_name.as_deref()).map(clean_value).transpose()?.filter(|n| !n.is_empty());
        let image = match input.signature.as_ref().and_then(|s| s.image_png_base64.as_deref()).filter(|s| !s.is_empty()) {
            Some(encoded) if is_signer => Some(store_signature_image(ctx, conn, encoded).await?),
            _ => None,
        };
        if is_signer && typed_name.is_none() && image.is_none() {
            return Err(bad_request("Draw or type your signature"));
        }
        let today = ctx.now.format("%Y-%m-%d").to_string();
        // Values are checked before conditions are applied, but a refused value only counts if
        // its field turns out to be shown.
        let mut candidates: Vec<Option<String>> = every.iter().map(|f| f.value.clone()).collect();
        let mut refused: Vec<Option<AppError>> = (0..every.len()).map(|_| None).collect();
        for &i in &own {
            let field = &every[i];
            let kind = FieldKind::parse(&field.kind).unwrap_or(FieldKind::Text);
            let spec = Spec::of(field);
            let label = if field.label.is_empty() { kind.as_str() } else { field.label.as_str() };
            let given = match input.values.iter().find(|v| v.field_id == field.id) {
                _ if field.read_only => None,
                Some(v) => Some(clean_value(&v.value)?),
                None => None,
            };
            let checked = |raw: &str| values::normalize(kind, &spec, raw).map_err(|e| bad_request(values::error_message(&spec, label, &e)));
            let value = match kind {
                FieldKind::Name => Ok(Some(party.name.clone())),
                FieldKind::Email => Ok(party.email.clone()),
                FieldKind::Date => Ok(Some(today.clone())),
                FieldKind::Signature => Ok(Some("signed".into())),
                FieldKind::Formula => Ok(None),
                FieldKind::Checkbox => match given.as_deref() {
                    None if field.read_only => Ok(field.value.clone()),
                    None | Some("") | Some("false") => Ok(Some("false".into())),
                    Some("true") => Ok(Some("true".into())),
                    Some(_) => Err(bad_request("A checkbox value is true or false")),
                },
                FieldKind::Radio => match given.as_deref() {
                    None => Ok(field.value.clone()),
                    Some("" | "false") => Ok(None),
                    Some("true") => Ok(spec.options.first().cloned()),
                    Some(v) => checked(v),
                },
                FieldKind::Image | FieldKind::File => Ok(field.file_id.and(field.value.clone())),
                FieldKind::Company => match given {
                    Some(v) => checked(&v),
                    None => Ok(field.value.clone()),
                }
                .map(|v| v.or_else(|| party.company.clone())),
                _ => match given {
                    Some(v) => checked(&v),
                    None => Ok(field.value.clone()),
                },
            };
            match value {
                Ok(v) => candidates[i] = v,
                Err(e) => {
                    candidates[i] = None;
                    refused[i] = Some(e);
                }
            }
        }
        let outcomes = logic::evaluate_rows(&every, Some(&candidates));
        let mut filled: Vec<(&FieldRow, Option<String>)> = Vec::with_capacity(own.len());
        for &i in &own {
            let field = &every[i];
            let kind = FieldKind::parse(&field.kind).unwrap_or(FieldKind::Text);
            let label = if field.label.is_empty() { kind.as_str() } else { field.label.as_str() };
            if !outcomes[i].visible {
                filled.push((field, None));
                continue;
            }
            if let Some(e) = refused[i].take() {
                return Err(e);
            }
            let value = outcomes[i].value.clone();
            let missing = match kind {
                FieldKind::Checkbox => field.required && value.as_deref() != Some("true"),
                FieldKind::Radio | FieldKind::Formula => false,
                _ => field.required && value.as_deref().is_none_or(str::is_empty),
            };
            if missing {
                return Err(bad_request(match kind {
                    FieldKind::Image | FieldKind::File => "Upload \u{201c}{label}\u{201d} first",
                    _ => "Fill in \u{201c}{label}\u{201d}",
                })
                .params([("label", &label)]));
            }
            filled.push((field, value));
        }
        let mut groups: Vec<&str> = filled.iter().filter_map(|(f, _)| f.group_key.as_deref()).collect();
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            let boxes: Vec<&(&FieldRow, Option<String>)> = filled.iter().filter(|(f, _)| f.group_key.as_deref() == Some(group)).collect();
            let chosen = boxes.iter().filter(|(_, v)| v.is_some()).count();
            let label = boxes.iter().map(|(f, _)| f.label.as_str()).find(|l| !l.is_empty()).unwrap_or("radio");
            let shown = boxes.iter().any(|(f, _)| own.iter().any(|i| every[*i].id == f.id && outcomes[*i].visible));
            if chosen > 1 {
                return Err(bad_request("Choose only one option for \u{201c}{label}\u{201d}").params([("label", &label)]));
            }
            if shown && chosen == 0 && boxes.iter().any(|(f, _)| f.required) {
                return Err(bad_request("Choose an option for \u{201c}{label}\u{201d}").params([("label", &label)]));
            }
        }
        for (field, value) in &filled {
            // An upload in a field that a condition hid is dropped, so it is neither stamped nor embedded.
            let dropped = value.is_none().then_some(field.file_id).flatten();
            sqlx::query("update fields set value = $2, file_id = case when $3 then null else file_id end where id = $1")
                .bind(field.id)
                .bind(value)
                .bind(dropped.is_some())
                .execute(&mut *conn)
                .await?;
            if !document.legal_hold {
                retire_file(conn, dropped).await?;
            }
        }

        let method = session.as_ref().map_or(party.auth_to_sign(), |s| s.a);
        let evidence = json!({
            "auth": method,
            "identity": session.as_ref().and_then(|s| s.i.as_deref()).map(|i| seal_identity(ctx.keys(), party.id, i)),
            "identityFull": session.as_ref().and_then(|s| s.n.as_deref()),
            "account": session.as_ref().and_then(|s| s.u),
            "ip": ctx.ip,
            "userAgent": ctx.user_agent,
            "signedAt": ctx.now,
            "documentSha256": document.original_sha256,
        });
        let signature = is_signer.then(|| json!({ "typedName": typed_name, "imageFileId": image.as_ref().map(|i| i.id) }));
        sqlx::query(
            "update parties set status = 'signed', signed_at = $2, signature = $3, evidence = $4, updated_at = now() where id = $1",
        )
        .bind(party.id)
        .bind(ctx.now)
        .bind(signature)
        .bind(&evidence)
        .execute(&mut *conn)
        .await?;
        audit(
            ctx,
            conn,
            Entry::new(if is_signer { "party.signed" } else { "party.approved" }, "document", document.id)
                .metadata(json!({ "party": party.id, "name": party.name, "method": method, "documentSha256": document.original_sha256 })),
        )
        .await?;
        notify::emit(
            conn,
            "document.signed",
            json!({ "documentId": document.id, "externalId": document.external_id, "partyId": party.id, "name": party.name }),
        )
        .await?;

        let all = parties(conn, document.id).await?;
        let completed = all.iter().all(|p| !p.must_act() || p.signed_at.is_some());
        if completed {
            enqueue(conn, "seal_document", json!({ "document": document.id }), None, Some(&format!("seal:{}", document.id))).await?;
        } else {
            notify::notify_turn(conn, &document).await?;
        }
        Ok(SignOutput { completed })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeclineInput {
    pub token: String,
    pub session: Option<String>,
    pub reason: Option<String>,
}

pub struct Decline;

#[async_trait]
impl Service for Decline {
    type Input = DeclineInput;
    type Output = super::Ok_;
    const META: Meta =
        Meta::mutation("signing.decline", "Decline to sign. Signing stops for everyone and the sender is told.", Access::Public);

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: DeclineInput) -> Result<super::Ok_> {
        let Resolved { party, document, session } = resolve_locked(ctx, conn, &input.token, input.session.as_deref()).await?;
        if document.status != status::PENDING || !party.must_act() || party.signed_at.is_some() || party.declined_at.is_some() {
            return Err(conflict("You cannot decline this document now"));
        }
        if !satisfied(party.auth_to_view(), session.as_ref()) {
            return Err(AppError::new(ErrorKind::Unauthorized, "Identify yourself with {method} first")
                .params([("method", &party.auth_to_view().label())]));
        }
        let reason = input.reason.as_deref().map(clean_value).transpose()?.filter(|r| !r.is_empty());
        sqlx::query("update parties set status = 'declined', declined_at = $2, decline_reason = $3, updated_at = now() where id = $1")
            .bind(party.id)
            .bind(ctx.now)
            .bind(&reason)
            .execute(&mut *conn)
            .await?;
        sqlx::query("update documents set status = 'declined', updated_at = now() where id = $1 and status = 'pending'")
            .bind(document.id)
            .execute(&mut *conn)
            .await?;
        audit(
            ctx,
            conn,
            Entry::new("party.declined", "document", document.id)
                .metadata(json!({ "party": party.id, "name": party.name, "reason": reason })),
        )
        .await?;
        enqueue(conn, "notify_declined", json!({ "document": document.id, "party": party.id }), None, None).await?;
        notify::emit(
            conn,
            "document.declined",
            json!({ "documentId": document.id, "externalId": document.external_id, "partyId": party.id, "reason": reason }),
        )
        .await?;
        Ok(super::Ok_::default())
    }
}

/// The party may change their attachments: it is their turn, they have not responded, and they
/// identified as needed to see the document.
async fn attachment_party(ctx: &Ctx, conn: &mut PgConnection, token: &str, session_token: Option<&str>) -> Result<Resolved> {
    let resolved = resolve_locked(ctx, conn, token, session_token).await?;
    let Resolved { party, document, session } = &resolved;
    if document.status != status::PENDING || !party.must_act() || party.signed_at.is_some() || party.declined_at.is_some() {
        return Err(conflict("Attachments can no longer be changed"));
    }
    if document.legal_hold {
        return Err(conflict("This document is on legal hold, so its attachments cannot be changed"));
    }
    if !current_turn(document, &parties(conn, document.id).await?).contains(&party.id) {
        return Err(conflict("It is not your turn yet. You will get an email when it is."));
    }
    if !satisfied(party.auth_to_view(), session.as_ref()) {
        return Err(AppError::new(ErrorKind::Unauthorized, "Identify yourself with {method} first")
            .params([("method", &party.auth_to_view().label())]));
    }
    Ok(resolved)
}

async fn request_of(conn: &mut PgConnection, party_id: Uuid, id: Uuid) -> Result<AttachmentRequest> {
    sqlx::query("select 1 from attachment_requests where id = $1 and party_id = $2 for update")
        .bind(id)
        .bind(party_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| crate::error::not_found("Attachment"))?;
    attachments::for_party(conn, party_id).await?.into_iter().find(|r| r.id == id).ok_or_else(|| crate::error::not_found("Attachment"))
}

async fn destroy_unreferenced(conn: &mut PgConnection, ids: &[Uuid]) -> Result<()> {
    crate::documents::delete_unused_files(conn, ids).await.map(|_| ())
}

/// For a file just replaced or removed; call it after the row that pointed at it has changed.
pub(crate) async fn retire_file(conn: &mut PgConnection, file_id: Option<Uuid>) -> Result<()> {
    match file_id {
        Some(id) => destroy_unreferenced(conn, &[id]).await,
        None => Ok(()),
    }
}

/// Files retired by earlier versions, which only marked them.
pub async fn sweep_retired_files(conn: &mut PgConnection) -> Result<()> {
    let ids: Vec<Uuid> = sqlx::query_scalar("select id from files where deleted_at is not null limit 1000").fetch_all(&mut *conn).await?;
    destroy_unreferenced(conn, &ids).await
}

/// Replacing a file costs storage and CPU, so a link can do it only so often.
async fn count_upload(conn: &mut PgConnection, table: &str, id: Uuid) -> Result<()> {
    let counted = sqlx::query(&format!("update {table} set uploads = uploads + 1 where id = $1 and uploads < $2"))
        .bind(id)
        .bind(MAX_UPLOADS_PER_REQUEST)
        .execute(&mut *conn)
        .await?;
    if counted.rows_affected() == 0 {
        return Err(too_many("This file was uploaded too many times. Ask the sender for help."));
    }
    Ok(())
}

/// Stores a file the party was asked for, cleaned first (see `attachments::clean`), replacing any
/// earlier upload for the same request.
pub async fn upload_attachment(
    ctx: &Ctx,
    conn: &mut PgConnection,
    token: &str,
    session_token: Option<&str>,
    request_id: Uuid,
    name: &str,
    bytes: Vec<u8>,
) -> Result<AttachmentRequest> {
    let Resolved { party, document, .. } = attachment_party(ctx, conn, token, session_token).await?;
    let request = request_of(conn, party.id, request_id).await?;
    count_upload(conn, "attachment_requests", request.id).await?;
    let photo = request.kind == attachments::KIND_PHOTO;
    let (file_name, content_type, body) =
        if photo { attachments::clean_photo(bytes).await? } else { attachments::clean(bytes, name).await? };
    let record = store_file(
        conn,
        &ctx.app.storage,
        ctx.keys(),
        NewFile { kind: if photo { "photo" } else { "attachment" }, name: &file_name, content_type, body: &body, uploaded_by: None },
    )
    .await?;
    sqlx::query("update attachment_requests set file_id = $2, uploaded_at = $3 where id = $1")
        .bind(request.id)
        .bind(record.id)
        .bind(ctx.now)
        .execute(&mut *conn)
        .await?;
    retire_file(conn, request.file_id).await?;
    audit(
        ctx,
        conn,
        Entry::new(if photo { "party.photo_taken" } else { "party.attachment_uploaded" }, "document", document.id).metadata(json!({
            "party": party.id, "name": party.name, "attachment": request.name, "file": record.name, "sha256": record.sha256,
        })),
    )
    .await?;
    request_of(conn, party.id, request_id).await
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoveAttachmentInput {
    pub token: String,
    pub session: Option<String>,
    /// The attachment request whose upload to remove.
    pub id: Uuid,
}

pub struct RemoveAttachment;

#[async_trait]
impl Service for RemoveAttachment {
    type Input = RemoveAttachmentInput;
    type Output = super::Ok_;
    const META: Meta = Meta::mutation("signing.remove_attachment", "Remove a file the party uploaded, before they sign.", Access::Public);

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: RemoveAttachmentInput) -> Result<super::Ok_> {
        let Resolved { party, document, .. } = attachment_party(ctx, conn, &input.token, input.session.as_deref()).await?;
        let request = request_of(conn, party.id, input.id).await?;
        if request.file_id.is_none() {
            return Ok(super::Ok_::default());
        }
        sqlx::query("update attachment_requests set file_id = null, uploaded_at = null where id = $1")
            .bind(request.id)
            .execute(&mut *conn)
            .await?;
        retire_file(conn, request.file_id).await?;
        audit(
            ctx,
            conn,
            Entry::new("party.attachment_removed", "document", document.id)
                .metadata(json!({ "party": party.id, "name": party.name, "attachment": request.name })),
        )
        .await?;
        Ok(super::Ok_::default())
    }
}

async fn upload_field(conn: &mut PgConnection, party_id: Uuid, id: Uuid) -> Result<FieldRow> {
    let field: FieldRow = sqlx::query_as(&format!(
        "select {FIELD_COLUMNS} from fields where id = $1 and party_id = $2 and kind in ('image', 'file') for update"
    ))
    .bind(id)
    .bind(party_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| crate::error::not_found("Field"))?;
    Ok(field)
}

/// Stores the image or file a party puts in one of their image or file fields, cleaned first
/// (images are re-encoded and scaled down, see `attachments`), replacing any earlier upload.
#[allow(clippy::too_many_arguments)]
pub async fn upload_field_file(
    ctx: &Ctx,
    conn: &mut PgConnection,
    token: &str,
    session_token: Option<&str>,
    field_id: Uuid,
    name: &str,
    bytes: Vec<u8>,
) -> Result<FieldRow> {
    let Resolved { party, document, .. } = attachment_party(ctx, conn, token, session_token).await?;
    let field = upload_field(conn, party.id, field_id).await?;
    count_upload(conn, "fields", field.id).await?;
    let image = field.kind == FieldKind::Image.as_str();
    let (file_name, content_type, body) =
        if image { attachments::clean_field_image(bytes, name).await? } else { attachments::clean(bytes, name).await? };
    let record = store_file(
        conn,
        &ctx.app.storage,
        ctx.keys(),
        NewFile { kind: if image { "field_image" } else { "field_file" }, name: &file_name, content_type, body: &body, uploaded_by: None },
    )
    .await?;
    sqlx::query("update fields set file_id = $2, value = $3 where id = $1")
        .bind(field.id)
        .bind(record.id)
        .bind(&record.name)
        .execute(&mut *conn)
        .await?;
    retire_file(conn, field.file_id).await?;
    audit(
        ctx,
        conn,
        Entry::new("party.field_file_uploaded", "document", document.id).metadata(json!({
            "party": party.id, "name": party.name, "field": field.id, "label": field.label, "file": record.name, "sha256": record.sha256,
        })),
    )
    .await?;
    upload_field(conn, party.id, field_id).await
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoveFieldFileInput {
    pub token: String,
    pub session: Option<String>,
    /// The image or file field to empty.
    pub field_id: Uuid,
}

pub struct RemoveFieldFile;

#[async_trait]
impl Service for RemoveFieldFile {
    type Input = RemoveFieldFileInput;
    type Output = super::Ok_;
    const META: Meta = Meta::mutation(
        "signing.remove_field_file",
        "Remove what the party uploaded to an image or file field, before they sign.",
        Access::Public,
    );

    async fn run(ctx: &Ctx, conn: &mut PgConnection, input: RemoveFieldFileInput) -> Result<super::Ok_> {
        let Resolved { party, document, .. } = attachment_party(ctx, conn, &input.token, input.session.as_deref()).await?;
        let field = upload_field(conn, party.id, input.field_id).await?;
        if field.file_id.is_none() {
            return Ok(super::Ok_::default());
        }
        sqlx::query("update fields set file_id = null, value = null where id = $1").bind(field.id).execute(&mut *conn).await?;
        retire_file(conn, field.file_id).await?;
        audit(
            ctx,
            conn,
            Entry::new("party.field_file_removed", "document", document.id)
                .metadata(json!({ "party": party.id, "name": party.name, "field": field.id, "label": field.label })),
        )
        .await?;
        Ok(super::Ok_::default())
    }
}

/// The PDF a party may see through their link: the document as sent while pending, the sealed
/// one once complete.
pub async fn signer_file(ctx: &Ctx, conn: &mut PgConnection, token: &str, session_token: Option<&str>) -> Result<FileRecord> {
    let Resolved { party, document, session } = resolve(ctx, conn, token, session_token).await?;
    if !satisfied(party.auth_to_view(), session.as_ref()) {
        return Err(AppError::new(ErrorKind::Unauthorized, "Identify yourself with {method} first")
            .params([("method", &party.auth_to_view().label())]));
    }
    let id = match document.status.as_str() {
        status::COMPLETED => document.sealed_file_id,
        _ => document.source_file_id,
    }
    .ok_or_else(invalid_link)?;
    if document.status == status::COMPLETED {
        audit(
            ctx,
            conn,
            Entry::new("party.downloaded", "document", document.id).metadata(json!({ "party": party.id, "name": party.name })),
        )
        .await?;
    }
    file_record(conn, id).await
}
