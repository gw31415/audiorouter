return function(ui, ref)
    return ui.column("headset", {
        ui.row("selection", {
            ui.preset_picker("presets", ref.selection),
            ui.scene_picker("scenes", ref.selection),
        }),
        ui.form("controls", ref.selection.form),
        ui.action("save", "scene.save"),
    })
end
