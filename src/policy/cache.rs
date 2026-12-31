//! Cache only bytecode compiled locally from exact UTF-8 sources, never VM
//! globals, disk bytecode or values from a previous evaluation.
use mlua::{ChunkMode, Compiler, Function, Lua};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::OnceLock};
const CAP: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Cache {
    programs: HashMap<String, Rc<[u8]>>,
    size: usize,
}
thread_local! {static CACHE:RefCell<Cache>=RefCell::new(Cache::default());}

// Only embedded sources use this path. Share immutable compiler output
// within this process, never a loaded function, environment or Lua state.
pub(super) struct Builtin {
    source: &'static str,
    bytes: OnceLock<Result<Vec<u8>, String>>,
}

impl Builtin {
    pub(super) const fn new(source: &'static str) -> Self {
        Self {
            source,
            bytes: OnceLock::new(),
        }
    }

    pub(super) fn program(
        &self,
        lua: &Lua,
        name: &str,
        env: Option<mlua::Table>,
    ) -> mlua::Result<Function> {
        let bytes = self
            .bytes
            .get_or_init(|| {
                Compiler::new()
                    .compile(self.source)
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| mlua::Error::runtime(format!("{name}: {e}")))?;
        load_bytes(lua, name, bytes, env)
    }
}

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
    load_bytes(lua, name, &bytes, env)
}

fn load_bytes(
    lua: &Lua,
    name: &str,
    bytes: &[u8],
    env: Option<mlua::Table>,
) -> mlua::Result<Function> {
    let chunk = lua.load(bytes).set_mode(ChunkMode::Binary).set_name(name);
    match env {
        Some(env) => chunk.set_environment(env),
        None => chunk,
    }
    .into_function()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_bytecode_keeps_environments_local() {
        static READ: Builtin = Builtin::new("value += 1; return value");
        let run = |initial: i32| {
            let lua = Lua::new();
            let env = lua.create_table().unwrap();
            env.set("value", initial).unwrap();
            let read = READ.program(&lua, "read", Some(env)).unwrap();
            assert_eq!(read.call::<i32>(()).unwrap(), initial + 1);
        };
        run(1);
        std::thread::spawn(move || run(20)).join().unwrap();
        run(50);
    }
}
