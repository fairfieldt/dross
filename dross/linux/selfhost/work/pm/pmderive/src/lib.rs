use proc_macro::{TokenStream, TokenTree};

#[proc_macro_derive(Hello)]
pub fn hello(input: TokenStream) -> TokenStream {
    let name = input.into_iter().filter_map(|t| if let TokenTree::Ident(i) = t { Some(i.to_string()) } else { None }).last().unwrap();
    format!("impl {name} {{ fn hello() -> &'static str {{ \"derive ran on {name}\" }} }}").parse().unwrap()
}
