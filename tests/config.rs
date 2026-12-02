//! Config fail-fast: env wajib kosong = error di boot. Test memakai reader
//! tiruan (map), bukan env proses — mengutak-atik `std::env` akan racy
//! antar test.

use salak::config::Config;

/// Map sederhana sebagai sumber env tiruan.
fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    let owned: Vec<(String, Option<String>)> = pairs
        .iter()
        // Tiruan `optional_env`: nilai kosong dianggap tidak diset.
        .map(|(k, v)| {
            (
                k.to_string(),
                if v.is_empty() {
                    None
                } else {
                    Some(v.to_string())
                },
            )
        })
        .collect();
    move |key| {
        owned
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.clone())
    }
}

#[test]
fn database_url_wajib() {
    let err = Config::from_reader(env_of(&[])).expect_err("harus gagal tanpa DATABASE_URL");
    assert_eq!(err.key, "DATABASE_URL");
}

#[test]
fn database_url_kosong_dianggap_tidak_diset() {
    let err = Config::from_reader(env_of(&[("DATABASE_URL", "")])).expect_err("harus gagal");
    assert_eq!(err.key, "DATABASE_URL");
}

#[test]
fn config_minimal_memakai_default_bind() {
    let cfg = Config::from_reader(env_of(&[("DATABASE_URL", "postgres://x/y")]))
        .expect("config minimal harus sah");
    assert_eq!(cfg.database_url, "postgres://x/y");
    assert_eq!(cfg.bind, "127.0.0.1:4002");
    assert!(cfg.iam.is_none(), "IAM_* tidak diset = auth tidak dipasang");
}

#[test]
fn salak_bind_override() {
    let cfg = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("SALAK_BIND", "0.0.0.0:4002"),
    ]))
    .expect("config harus sah");
    assert_eq!(cfg.bind, "0.0.0.0:4002");
}

// NATS_URL (tiket #8) — opsional: tidak diset = outbox worker mati dengan
// warning di boot (pola "auth warn" IAM), event menunggu di tabel outbox.
#[test]
fn nats_url_default_none() {
    let cfg = Config::from_reader(env_of(&[("DATABASE_URL", "postgres://x/y")]))
        .expect("config minimal harus sah");
    assert!(
        cfg.nats_url.is_none(),
        "NATS_URL tidak diset = worker tidak menyala"
    );
}

#[test]
fn nats_url_kosong_dianggap_tidak_diset() {
    let cfg = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("NATS_URL", ""),
    ]))
    .expect("config harus sah");
    assert!(cfg.nats_url.is_none(), "NATS_URL= kosong = tidak diset");
}

#[test]
fn nats_url_dibaca_dari_env() {
    let cfg = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("NATS_URL", "nats://localhost:4225"),
    ]))
    .expect("config harus sah");
    assert_eq!(cfg.nats_url.as_deref(), Some("nats://localhost:4225"));
}

#[test]
fn iam_lengkap_dibaca() {
    let cfg = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
        ("IAM_JWKS_URL", "http://iam:8080/.well-known/jwks.json"),
        ("IAM_JWT_AUDIENCE", "salak"),
    ]))
    .expect("config harus sah");

    let iam = cfg.iam.expect("IAM_* lengkap = Some");
    assert_eq!(iam.iam_url, "http://iam:8080");
    assert_eq!(iam.iam_jwks_url, "http://iam:8080/.well-known/jwks.json");
    assert_eq!(iam.jwt_audience.as_deref(), Some("salak"));
    assert!(iam.jwt_issuer.is_none());
}

#[test]
fn iam_setengah_terisi_itu_error() {
    // IAM_URL ada, JWKS kosong → gagal sekarang, bukan 500 di request pertama.
    let err = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
    ]))
    .expect_err("harus gagal");
    assert_eq!(err.key, "IAM_URL/IAM_JWKS_URL");
}

#[test]
fn iam_app_slug_default_salak_dan_bisa_ditimpa() {
    let minimal = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
        ("IAM_JWKS_URL", "http://iam:8080/.well-known/jwks.json"),
    ]))
    .expect("config harus sah");
    let iam = minimal.iam.expect("Some");
    assert_eq!(iam.app_slug, "salak", "default = slug app salak");

    let override_ = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
        ("IAM_JWKS_URL", "http://iam:8080/.well-known/jwks.json"),
        ("IAM_APP_SLUG", "salak-staging"),
    ]))
    .expect("config harus sah");
    assert_eq!(override_.iam.unwrap().app_slug, "salak-staging");
}

#[test]
fn mutating_roles_default_dan_override() {
    let minimal = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
        ("IAM_JWKS_URL", "http://iam:8080/.well-known/jwks.json"),
    ]))
    .expect("config harus sah");
    let iam = minimal.iam.expect("Some");
    assert_eq!(iam.mutating_roles, vec!["admin", "superadmin"]);

    let wildcard = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
        ("IAM_JWKS_URL", "http://iam:8080/.well-known/jwks.json"),
        ("MUTATING_ROLES", "gudang,kepala-gudang"),
    ]))
    .expect("config harus sah");
    assert_eq!(
        wildcard.iam.unwrap().mutating_roles,
        vec!["gudang", "kepala-gudang"]
    );
}

#[test]
fn auth_config_murni_dari_reader() {
    let cfg = Config::from_reader(env_of(&[
        ("DATABASE_URL", "postgres://x/y"),
        ("IAM_URL", "http://iam:8080"),
        ("IAM_JWKS_URL", "http://iam:8080/.well-known/jwks.json"),
        ("IAM_JWT_AUDIENCE", "salak"),
        ("MUTATING_ROLES", "gudang"),
    ]))
    .expect("config harus sah");
    let auth = salak::config::auth_config(cfg.iam.as_ref().unwrap());
    assert_eq!(auth.iam_url, "http://iam:8080");
    assert_eq!(auth.mutating_roles, vec!["gudang"]);
    assert_eq!(auth.jwt_audience.as_deref(), Some("salak"));
}
