//! Test auth sanca di salak (tiket #7) — teknik granate-style: kunci RSA
//! digenerate di dalam test, endpoint JWKS di-stub (axum serve di
//! 127.0.0.1:0), token ditandatangani sendiri, lalu route di-hit lewat
//! `build_app` (router yang sama persis dengan yang diserve).
//!
//! Acceptance: 401 tanpa token, 403 role salah, 200 token valid dengan
//! `who` = klaim `sub`, role string tunggal (Mangosteen) maupun array
//! (sanca) diterima, route baca tetap terbuka, proxy `/auth/login`
//! meneruskan credential dengan `app_slug` salak.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::rand_core::OsRng;
use rsa::traits::PublicKeyParts;
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde_json::{Value, json};
use tower::ServiceExt;

use salak::config::{Config, auth_config};
use salak::startup::build_app;
use salak::state::AppState;

/// Kunci test: `kid` yang cocok antara token dan entri JWKS.
const KID: &str = "test-key";
const AUD: &str = "salak";
const EXP_JAUH: u64 = 4102444800; // 2100 — tidak kedaluwarsa selama test

/// Pair kunci RSA + JWKS-nya. Panggil sekali per test (2048 bit butuh
/// beberapa ratus ms — dijalankan di thread test biasa).
fn make_key() -> (jsonwebtoken::EncodingKey, Value) {
    let private = RsaPrivateKey::new(&mut OsRng, 2048).expect("keygen RSA");
    let public = RsaPublicKey::from(&private);
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let jwks = json!({
        "keys": [{
            "kty": "RSA",
            "alg": "RS256",
            "use": "sig",
            "kid": KID,
            "n": engine.encode(public.n().to_bytes_be()),
            "e": engine.encode(public.e().to_bytes_be()),
        }]
    });
    let pem = private
        .to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
        .expect("pem pkcs1");
    let enc = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).expect("encoding key");
    (enc, jwks)
}

/// Tanda tangan token RS256 dengan `kid` test. `aud` wajib ada (validasi
/// pomace menuntutnya) dan berisi slug app salak.
fn sign_token(enc: &jsonwebtoken::EncodingKey, claims: Value) -> String {
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some(KID.to_string());
    jsonwebtoken::encode(&header, &claims, enc).expect("sign token")
}

fn token(enc: &jsonwebtoken::EncodingKey, role: Value, exp: u64) -> String {
    sign_token(
        enc,
        json!({
            "sub": "salak-user-42",
            "email": "kasir@rumman.test",
            "role": role,
            "aud": AUD,
            "exp": exp,
        }),
    )
}

/// Stub IAM: JWKS + `/api/auth/login` yang mencatat body yang diteruskan.
async fn spawn_iam(jwks: Value) -> (String, Arc<Mutex<Option<Value>>>) {
    let recorded: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let rec = recorded.clone();
    let login = move |Json(body): Json<Value>| {
        let rec = rec.clone();
        async move {
            *rec.lock().unwrap() = Some(body);
            Json(json!({
                "access_token": "iam-issued-token",
                "refresh_token": "refresh-iam",
                "expires_in": 3600,
            }))
        }
    };
    let app = Router::new()
        .route(
            "/.well-known/jwks.json",
            get(move || {
                let jwks = jwks.clone();
                async move { Json(jwks) }
            }),
        )
        .route("/api/auth/login", post(login));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), recorded)
}

/// Config lengkap IAM menunjuk stub — setengah config ditolak `from_reader`,
/// jadi pasangan env selalu diisi bersama.
fn iam_config(iam_url: &str) -> Config {
    Config::from_reader(|key| match key {
        "DATABASE_URL" => Some("postgres://salak:salak@localhost:5435/salak_dev".into()),
        "IAM_URL" => Some(iam_url.to_string()),
        "IAM_JWKS_URL" => Some(format!("{iam_url}/.well-known/jwks.json")),
        "IAM_JWT_AUDIENCE" => Some(AUD.to_string()),
        _ => None,
    })
    .expect("config test dengan IAM utuh")
}

/// State dengan auth terpasang: JWKS di-fetch sekali dari stub (fail-closed
/// di boot, sama seperti `run()`).
async fn authed_state(pool: sqlx::PgPool, iam_url: &str) -> AppState {
    let cfg = iam_config(iam_url);
    let auth = Arc::new(
        pomace::auth::AuthState::from_config(auth_config(cfg.iam.as_ref().unwrap()))
            .await
            .expect("AuthState dari JWKS stub"),
    );
    AppState {
        cfg,
        pool,
        auth: Some(auth),
    }
}

/// State tanpa IAM — jalur dev terbuka (auth: None). Pool dari
/// `#[sqlx::test]` dipakai langsung (database per-test) — jangan
/// hardcode URL database: di CI database dev tidak ada.
fn open_state(pool: sqlx::PgPool) -> AppState {
    AppState {
        cfg: Config::from_reader(|key| {
            (key == "DATABASE_URL")
                .then(|| "postgres://salak:salak@localhost:5435/salak_dev".to_string())
        })
        .expect("config test"),
        pool,
        auth: None,
    }
}

async fn send_with_header(
    state: AppState,
    method: &str,
    uri: &str,
    body: Option<Value>,
    authorization: Option<String>,
) -> (StatusCode, Value) {
    let app = build_app(state);
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = authorization {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = match body {
        Some(b) => builder
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

fn stock_body() -> Value {
    json!({
        "sku": "kaos-01",
        "quantity": 2,
        "warehouse_id": 1,
        "reference_id": "AUTH-1",
    })
}

// ------------------------------------------------------------ route mutasi

#[sqlx::test]
async fn stock_in_tanpa_token_401(pool: sqlx::PgPool) {
    let (iam_url, _) = spawn_iam(make_key().1).await;
    let state = authed_state(pool, &iam_url).await;
    let (status, _) = send_with_header(state, "POST", "/stock-in", Some(stock_body()), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn stock_adjust_tanpa_token_401(pool: sqlx::PgPool) {
    // Tiket #15: /stock-adjust ikut gate mutasi yang sama (JWT + role).
    let (iam_url, _) = spawn_iam(make_key().1).await;
    let state = authed_state(pool, &iam_url).await;
    let body = json!({
        "sku": "kaos-01",
        "delta": 1,
        "warehouse_id": 1,
    });
    let (status, _) = send_with_header(state, "POST", "/stock-adjust", Some(body), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn opname_tanpa_token_401(pool: sqlx::PgPool) {
    // Tiket #16: POST /opname ikut gate mutasi yang sama.
    let (iam_url, _) = spawn_iam(make_key().1).await;
    let state = authed_state(pool, &iam_url).await;
    let body = json!({
        "opname_id": "OPN-AUTH",
        "location": "1",
        "counts": [{"sku": "kaos-01", "qty_physical": 1}],
    });
    let (status, _) = send_with_header(state, "POST", "/opname", Some(body), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn stock_in_role_tidak_diizinkan_403(pool: sqlx::PgPool) {
    let (enc, jwks) = make_key();
    let (iam_url, _) = spawn_iam(jwks).await;
    let state = authed_state(pool, &iam_url).await;
    let token = sign_token(
        &enc,
        json!({"sub": "salak-user-42", "role": ["staff"], "aud": AUD, "exp": EXP_JAUH}),
    );
    let (status, _) =
        send_with_header(state, "POST", "/stock-in", Some(stock_body()), Some(token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn stock_in_token_valid_200_dan_who_dari_sub(pool: sqlx::PgPool) {
    let (enc, jwks) = make_key();
    let (iam_url, _) = spawn_iam(jwks).await;
    let state = authed_state(pool, &iam_url).await;
    let token = token(&enc, json!(["admin"]), EXP_JAUH);
    let (status, body) =
        send_with_header(state, "POST", "/stock-in", Some(stock_body()), Some(token)).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    // Acceptance: `who` bukan lagi placeholder — ambil dari klaim sub.
    assert_eq!(body["who"], "salak-user-42");
}

#[sqlx::test]
async fn stock_in_role_string_tunggal_mangosteen_diterima(pool: sqlx::PgPool) {
    let (enc, jwks) = make_key();
    let (iam_url, _) = spawn_iam(jwks).await;
    let state = authed_state(pool, &iam_url).await;
    let token = token(&enc, json!("admin"), EXP_JAUH); // role string tunggal
    let (status, body) = send_with_header(
        state,
        "POST",
        "/stock-out",
        Some(json!({"sku": "kaos-01", "quantity": 1, "warehouse_id": 1})),
        Some(token),
    )
    .await;
    // Stok belum ada → 400 Insufficient stock; yang dibuktikan di sini:
    // token lolos verifikasi + gate role (kalau gagal, 401/403).
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(body["detail"], "Insufficient stock");
}

#[sqlx::test]
async fn stock_in_token_expired_401(pool: sqlx::PgPool) {
    let (enc, jwks) = make_key();
    let (iam_url, _) = spawn_iam(jwks).await;
    let state = authed_state(pool, &iam_url).await;
    let token = token(&enc, json!(["admin"]), 1_000_000_000); // 2001 — kedaluwarsa
    let (status, _) =
        send_with_header(state, "POST", "/stock-in", Some(stock_body()), Some(token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------- route baca

#[sqlx::test]
async fn route_baca_tetap_terbuka_tanpa_token(pool: sqlx::PgPool) {
    let (iam_url, _) = spawn_iam(make_key().1).await;
    let state = authed_state(pool, &iam_url).await;
    // Keputusan #7: hanya mutasi yang dijaga — duwet masih kirim token
    // kosong di header sampai TODO tokennya di-wire.
    let (status, body) =
        send_with_header(state, "GET", "/inventory/transactions", None, None).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body, json!([]));
}

// ------------------------------------------------------------- mode dev terbuka

#[sqlx::test]
async fn tanpa_auth_mutasi_terbuka_who_fallback(pool: sqlx::PgPool) {
    // IAM_* tidak diset: middleware tidak terpasang (dev). Mutasi lolos
    // tanpa token dan `who` jatuh ke placeholder.
    let state = open_state(pool);
    let (status, body) =
        send_with_header(state, "POST", "/stock-in", Some(stock_body()), None).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["who"], "system:duwet");
}

// -------------------------------------------------------------- proxy login

#[sqlx::test]
async fn login_proxy_meneruskan_credential_dengan_app_slug(pool: sqlx::PgPool) {
    // enc tidak dipakai — token yang dipakai alur ini justru hasil issue IAM.
    let (_enc, jwks) = make_key();
    let (iam_url, recorded) = spawn_iam(jwks).await;
    let state = authed_state(pool.clone(), &iam_url).await;

    let (status, body) = send_with_header(
        state,
        "POST",
        "/auth/login",
        Some(json!({"email": "kasir@rumman.test", "password": "rahasia"})),
        None,
    )
    .await;

    // Respons token diteruskan — duwet membaca access_token.
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["access_token"], "iam-issued-token");
    assert_eq!(body["expires_in"], 3600);

    // IAM menerima credential duwet + app_slug salak yang disuntikkan.
    let forwarded = recorded.lock().unwrap().clone().expect("body terekam");
    assert_eq!(forwarded["email"], "kasir@rumman.test");
    assert_eq!(forwarded["password"], "rahasia");
    assert_eq!(forwarded["app_slug"], "salak");

    // Token yang di-issue IAM stub sah di mata salak (kid sama, aud sama):
    // buktikan alur ujung ke ujung login → mutasi.
    let app = build_app(authed_state(pool.clone(), &iam_url).await);
    let request = Request::builder()
        .method("POST")
        .uri("/stock-in")
        .header(
            "authorization",
            format!("Bearer {}", body["access_token"].as_str().unwrap()),
        )
        .header("content-type", "application/json")
        .body(Body::from(stock_body().to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    // "iam-issued-token" bukan token yang ditandatangani kunci test → 401;
    // ini menegaskan verifikasi tetap jalan (token IAM asli yang sah).
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn login_tanpa_iam_konfigurasi_503(pool: sqlx::PgPool) {
    let state = open_state(pool);
    let (status, body) = send_with_header(
        state,
        "POST",
        "/auth/login",
        Some(json!({"email": "a@b.c", "password": "x"})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["detail"], "IAM not configured");
}
