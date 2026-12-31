// Test the example presets explicitly. A normal config init never installs them.
pub fn example(root: &std::path::Path) {
    for (name, text) in [
        (
            "main.luau",
            "return {select=function(ctx) return ctx:scene(\"desk\") end}\n",
        ),
        (
            "presets/voice.luau",
            include_str!("../../examples/headset/presets/voice.luau"),
        ),
        (
            "presets/record.luau",
            include_str!("../../examples/headset/presets/record.luau"),
        ),
        (
            "scenes/desk.toml",
            "preset = \"voice\"\nversion = 4\n[required_output_fx]\n[params]\n",
        ),
    ] {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}
