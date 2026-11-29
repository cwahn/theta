use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{DeriveInput, Result, Type, parse_macro_input, parse_quote};

pub fn derive(src: TokenStream) -> TokenStream {
    let src = parse_macro_input!(src as DeriveInput);

    expand(&src)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand(input: &DeriveInput) -> Result<TokenStream2> {
    let mut snapshot = None;

    for attr in &input.attrs {
        if !(attr.path().is_ident("theta")) {
            continue;
        }

        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("snapshot") {
                return Err(meta.error("expected `snapshot = Type`"));
            }

            if snapshot.is_some() {
                return Err(meta.error("duplicate snapshot type"));
            }

            snapshot = Some(meta.value()?.parse::<Type>()?);

            Ok(())
        })?;
    }

    let snapshot = snapshot.unwrap_or_else(|| parse_quote!(Self));
    let name = &input.ident;
    let (impl_params, ty_generics, where_clause) = input.generics.split_for_impl();

    Ok(quote! {
        impl #impl_params ::theta::persistence::PersistentActor for #name #ty_generics #where_clause {
            type Snapshot = #snapshot;
            type RuntimeArgs = ();
            type ActorArgs = #snapshot;

            fn persistent_args(snapshot: Self::Snapshot, (): Self::RuntimeArgs) -> Self::ActorArgs {
                snapshot
            }
        }
    })
}
