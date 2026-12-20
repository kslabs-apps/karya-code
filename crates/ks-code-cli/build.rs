// The icon, the name and the version inside karya.exe: the same code as the app's.
#[path = "../../build.rs"]
mod resources;

fn main() {
    resources::main()
}
