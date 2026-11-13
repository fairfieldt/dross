//! Host-side export of the touch shell's layout, for native framebuffer tests: `home WIDTH HEIGHT CUTOUT_W CUTOUT_H APPS`,
//! all in compositor units.
use oscar_desktop::{canvas::Rect, server::Server, status::Cutout};
fn rect(r: Rect) -> String {
    format!("[{},{},{},{}]", r.x, r.y, r.w, r.h)
}
fn main() {
    let args: Vec<u32> = std::env::args().skip(1).map(|a| a.parse().unwrap()).collect();
    let mut server = Server::new(args[0], args[1]).unwrap();
    server.set_input_service(1, true);
    server.set_cutout(Cutout { width: args[2], height: args[3] });
    let apps = (0..args[4]).map(|i| oscar_desktop::server::HomeApp { command: i.to_string(), name: i.to_string() }).collect();
    server.set_home_apps(apps);
    let home = server.home_layout();
    let cells: Vec<String> = (0..home.per_page().min(args[4] as usize)).map(|slot| rect(home.cell(slot))).collect();
    let rows: Vec<String> = (0..4).map(|row| rect(home.row(row))).collect();
    let forward = home.pager.map_or(String::from("null"), |pager| rect(pager[1]));
    println!(
        "{{\"status\":{},\"per_page\":{},\"forward\":{forward},\"search\":{},\"tabs\":[{},{}],\"cells\":[{}],\"rows\":[{}]}}",
        server.status_height(),
        home.per_page(),
        rect(home.search),
        rect(home.tabs[0]),
        rect(home.tabs[1]),
        cells.join(","),
        rows.join(",")
    );
}
