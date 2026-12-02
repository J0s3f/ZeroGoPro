// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
fn main() {
    if let Err(error) = zerogopro::app::run(std::env::args().collect()) {
        eprintln!("zerogopro: {error}");
        std::process::exit(1);
    }
}
