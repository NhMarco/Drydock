use super::super::*;

impl DrydockApp {
    pub(in crate::ui) fn guide_page(&mut self, ui: &mut egui::Ui) {
        if back_button(ui, "Return to the previous page").clicked() {
            self.navigate_back();
            return;
        }
        ui.add_space(14.0);
        page_heading(ui, "HOW IT WORKS");
        ui.add_space(18.0);

        // Segmented switch between the two walkthroughs.
        egui::Frame::new()
            .fill(SURFACE_SUNKEN)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(11)
            .inner_margin(4)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if guide_tab(ui, "ACTIVATION", self.guide_flow == GuideFlow::Activation).clicked() {
                        self.guide_flow = GuideFlow::Activation;
                    }
                    if BRAND.features.denuvo_fix
                        && guide_tab(ui, "FIXES", self.guide_flow == GuideFlow::Fixes).clicked()
                    {
                        self.guide_flow = GuideFlow::Fixes;
                    }
                });
            });
        ui.add_space(20.0);

        // Each flow is three clear stages so the whole process reads at a glance.
        type GuideStep = (&'static str, &'static str);
        type GuideStage = (&'static str, &'static str, &'static [GuideStep]);
        const ACTIVATION_STAGES: [GuideStage; 3] = [
            (
                "PREPARE",
                "Get your library and a game ready.",
                &[
                    (
                        "Set your Steam folder",
                        "Open Settings, point {product} at your Steam folder, and it reads your installed games.",
                    ),
                    (
                        "Install the Steam Service",
                        "In Settings, install the Steam Service — it is required before a game can be added to Steam.",
                    ),
                    (
                        "Download the game fully",
                        "Add a supported game and let Steam finish downloading it completely before activating.",
                    ),
                ],
            ),
            (
                "ACTIVATE",
                "Turn a request code into a signed entitlement.",
                &[
                    (
                        "Generate a request code",
                        "Open Activation, pick the installed game, generate the request code, and copy it.",
                    ),
                    (
                        "Submit it in Discord",
                        "Open a Steam ticket in Discord, choose Activation Code, and paste the request code.",
                    ),
                    (
                        "Enter the response code",
                        "Type the eight-character response code the bot returns, then select Activate.",
                    ),
                ],
            ),
            (
                "PLAY",
                "Verified, protected, and ready.",
                &[
                    (
                        "Automatic verification",
                        "{product} checks the signature, device, machine, App ID, lifetime, and payload integrity.",
                    ),
                    (
                        "Keep updates paused",
                        "Leave game updates disabled for the entitlement so it keeps working, then launch and play.",
                    ),
                ],
            ),
        ];
        const FIXES_STAGES: [GuideStage; 3] = [
            (
                "PREPARE",
                "Get the cracked version of the game.",
                &[
                    (
                        "Set your Steam folder",
                        "Open Settings and point {product} at your Steam folder so it can see your installed games.",
                    ),
                    (
                        "Install the Steam Service",
                        "In Settings, install the Steam Service — it must be current before a fix can be applied.",
                    ),
                    (
                        "Get the cracked version",
                        "On the game's page, choose Add cracked version to Steam from the Steam menu — or Download cracked version from the Download menu to let {product} fetch it.",
                    ),
                ],
            ),
            (
                "APPLY THE FIX",
                "One click installs everything the fix needs.",
                &[
                    (
                        "Find a game with a fix",
                        "In the Store, set the Fixes filter to Available. Fixes are offered for games that run from Steam alone — not for ones that need the EA app, Ubisoft Connect or the Rockstar launcher.",
                    ),
                    (
                        "Select Apply Fix",
                        "On the game's page or in its Library menu: {product} installs the matching unlock and unpacks the fix files over your game. A cracked version {product} downloaded gets its fix by itself.",
                    ),
                    (
                        "Let it finish",
                        "Large fixes take a while to download and unpack — keep {product} open until it reports success.",
                    ),
                ],
            ),
            (
                "PLAY",
                "Fixed, locked to a working build, and ready.",
                &[
                    (
                        "Stays on the fixed build",
                        "The fix's unlock pins the build it is made for, so Steam does not update the game past it.",
                    ),
                    (
                        "Launch and play",
                        "Start the game from Steam as usual — the fix is already in place.",
                    ),
                ],
            ),
        ];

        let stages: &[GuideStage] = match self.guide_flow {
            GuideFlow::Activation => &ACTIVATION_STAGES,
            GuideFlow::Fixes => &FIXES_STAGES,
        };
        let mut step = 1;
        for (index, (stage, stage_subtitle, steps)) in stages.iter().enumerate() {
            if index > 0 {
                ui.add_space(16.0);
            }
            // Where the Steam Service cannot run, its step goes and the cracked version comes from
            // the Download menu alone.
            let steps: Vec<GuideStep> = steps
                .iter()
                .copied()
                .filter_map(|entry| match entry.0 {
                    _ if STEAM_SERVICE_SUPPORTED => Some(entry),
                    "Install the Steam Service" => None,
                    "Get the cracked version" => Some((
                        entry.0,
                        "On the game's page, choose Download cracked version from the Download menu to let {product} fetch it.",
                    )),
                    _ => Some(entry),
                })
                .collect();
            guide_stage(ui, index + 1, stage, stage_subtitle, &steps, &mut step);
        }
    }
}
