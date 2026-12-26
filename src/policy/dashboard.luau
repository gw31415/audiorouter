return function(ui, ref)
    return ui.column("workspace", { compact = true }, {
        ui.row("toolbar", {
            ui.preset_picker("presets", ref.selection),
            ui.scene_picker("scenes", ref.selection),
            ui.form("engine", ref.engine),
            ui.action("apply", "draft.apply"),
            ui.action("save", "scene.save"),
        }),
        ui.split("main", { initial_right_width = 320 }, {
            ui.graph("patchbay", ref.graph, {
                selection = ref.focus,
                connect = "route.draft_add",
                edge = ui.row("edge", {
                    ui.field("level", ref.edge.gain_db),
                    ui.field("mute", ref.edge.mute),
                }),
            }),
            ui.tabs("inspector", {
                ui.form("preset", ref.selection.form),
                ui.form("selected", ref.focus.form),
                ui.channel_matrix("channels", ref.focus.channels),
                ui.list("devices", ref.devices),
            }),
        }),
        ui.tabs("bottom", {
            ui.list("diagnostics", ref.diagnostics, { select = "view.focus_target" }),
            ui.preview("changes", ref.draft.diff),
            ui.list("log", ref.logs),
        }),
    })
end
