//! Tera template for `POST /api/market-data/scanner/generate-lua` (non-LLM code generation).

use std::sync::OnceLock;
use tera::{Context, Tera};

static LUA_GENERATOR_TERA: OnceLock<Tera> = OnceLock::new();

fn tera_engine() -> &'static Tera {
    LUA_GENERATOR_TERA.get_or_init(|| {
        let src = include_str!("../templates/lua_generator.tera");
        let mut tera = Tera::default();
        tera
            .add_raw_template("lua_generator.tera", src)
            .expect("lua_generator.tera must parse");
        tera.autoescape_on(vec![]);
        tera
    })
}

/// Render `lua_generator.tera` with the given context.
pub fn render_lua_generator(ctx: &Context) -> Result<String, tera::Error> {
    tera_engine().render("lua_generator.tera", ctx)
}
