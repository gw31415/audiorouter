//! Cache only bytecode compiled locally from exact UTF-8 sources, never VM
//! globals, disk bytecode or values from a previous evaluation.
use mlua::{ChunkMode, Compiler, Function, Lua};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
const CAP: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Cache {
    programs: HashMap<String, Rc<[u8]>>,
    size: usize,
}
thread_local! {static CACHE:RefCell<Cache>=RefCell::new(Cache::default());}

pub fn program(
    lua: &Lua,
    name: &str,
    src: &str,
    env: Option<mlua::Table>,
) -> mlua::Result<Function> {
    let bytes = CACHE.with_borrow_mut(|cache| -> mlua::Result<Rc<[u8]>> {
        if let Some(b) = cache.programs.get(src) {
            return Ok(b.clone());
        }
        let code: Rc<[u8]> = Compiler::new()
            .compile(src)
            .map_err(|e| mlua::Error::runtime(format!("{name}: {e}")))?
            .into();
        let size = src.len() + code.len();
        if cache.size + size > CAP || cache.programs.len() >= 512 {
            *cache = Cache::default()
        }
        if size <= CAP {
            cache.programs.insert(src.to_owned(), code.clone());
            cache.size += size;
        }
        Ok(code)
    })?;
    let chunk = lua
        .load(bytes.as_ref())
        .set_mode(ChunkMode::Binary)
        .set_name(name);
    match env {
        Some(env) => chunk.set_environment(env),
        None => chunk,
    }
    .into_function()
}
