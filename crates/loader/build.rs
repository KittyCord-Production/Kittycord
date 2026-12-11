#[path = "winres.rs"] mod winres;

fn main() {
   winres::embed(
      winres::Kind::Dll,
      "phoenix.dll",
      "Kittycord runtime for Discord Phoenix",
      None,
   );
}
