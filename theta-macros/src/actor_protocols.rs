use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Error, Ident, LitStr, Meta, Result, Type, TypePath, punctuated::Punctuated};

#[derive(Debug, Clone, Copy)]
pub(super) struct ProtocolSet {
    pub(super) http: bool,
    pub(super) mcp: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BehaviorProtocolAttrs {
    pub(super) http: bool,
    pub(super) mcp: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ProtocolOperation<'a> {
    pub(super) message_type: &'a TypePath,
    pub(super) return_type: Option<&'a Type>,
    pub(super) tag: usize,
    pub(super) attrs: BehaviorProtocolAttrs,
}

pub(super) fn parse_behavior_attrs(
    attrs: &[Attribute],
    actor: ProtocolSet,
) -> Result<BehaviorProtocolAttrs> {
    let mut behavior = BehaviorProtocolAttrs::inherited(actor);

    for attr in attrs {
        let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;

        if attr.path().is_ident("actor_http") {
            let metas = attr.parse_args_with(parser)?;

            for meta in metas {
                let Meta::Path(path) = meta else {
                    return Err(Error::new_spanned(
                        meta,
                        "unsupported #[actor_http(...)] argument",
                    ));
                };

                if path.is_ident("skip") {
                    behavior.http = false;
                } else if path.is_ident("export") {
                    behavior.http = true;
                } else {
                    return Err(Error::new_spanned(
                        path,
                        "unknown #[actor_http(...)] argument",
                    ));
                }
            }

            continue;
        }

        if !attr.path().is_ident("actor_mcp") {
            continue;
        }

        let metas = attr.parse_args_with(parser)?;

        for meta in metas {
            let Meta::Path(path) = meta else {
                return Err(Error::new_spanned(
                    meta,
                    "unsupported #[actor_mcp(...)] argument",
                ));
            };

            if path.is_ident("skip") {
                behavior.mcp = false;
            } else if path.is_ident("export") {
                behavior.mcp = true;
            } else {
                return Err(Error::new_spanned(
                    path,
                    "unknown #[actor_mcp(...)] argument",
                ));
            }
        }
    }

    Ok(behavior)
}

pub(super) fn generate_actor_protocol_impls(
    actor_ident: &Ident,
    flags: ProtocolSet,
    operations: &[ProtocolOperation<'_>],
) -> TokenStream {
    let actor_name = actor_ident.to_string();
    let http_defs = operations.iter().filter(|o| o.attrs.http).map(|oper| {
        let msg_ty = oper.message_type;
        let name = operation_name(msg_ty);
        let msg_name = message_type_name(msg_ty);
        let rets = oper.return_type.map_or_else(|| "()".to_owned(), type_name);
        let tag = u32::try_from(oper.tag).expect("actor message tag overflowed u32");

        quote! {
            ::theta::http::HttpOperationDef {
                name: #name,
                message: ::theta::http::HttpTypeDef {
                    rust_name: #msg_name,
                },
                return_rust_name: #rets,
                tag: #tag,
            }
        }
    });
    let mcp_defs = operations.iter().filter(|o| o.attrs.mcp).map(|oper| {
        let msg_ty = oper.message_type;
        let tool = mcp_tool_name(actor_ident, msg_ty);
        let msg_name = message_type_name(msg_ty);
        let rets = oper.return_type.map_or_else(|| "()".to_owned(), type_name);
        let tag = u32::try_from(oper.tag).expect("actor message tag overflowed u32");

        quote! {
            ::theta::mcp::McpToolDef {
                name: #tool,
                message: ::theta::mcp::McpTypeDef {
                    rust_name: #msg_name,
                },
                return_rust_name: #rets,
                tag: #tag,
            }
        }
    });
    let http_impl = (cfg!(feature = "http") && flags.http).then(|| {
        quote! {
            impl ::theta::http::ActorHttpSurface for #actor_ident {
                fn http_surface() -> ::theta::http::HttpActorDef {
                    ::theta::http::HttpActorDef {
                        actor_name: #actor_name,
                        operations: vec![#(#http_defs),*],
                    }
                }
            }
        }
    });
    let mcp_impl = (cfg!(feature = "mcp") && flags.mcp).then(|| {
        quote! {
            impl ::theta::mcp::ActorMcpSurface for #actor_ident {
                fn mcp_surface() -> ::theta::mcp::McpActorDef {
                    ::theta::mcp::McpActorDef {
                        actor_name: #actor_name,
                        tools: vec![#(#mcp_defs),*],
                    }
                }
            }
        }
    });

    quote! {
        #http_impl
        #mcp_impl
    }
}

fn operation_name(msg_ty: &TypePath) -> LitStr {
    LitStr::new(
        &heck::AsKebabCase(message_type_name(msg_ty)).to_string(),
        msg_ty.path.segments.last().unwrap().ident.span(),
    )
}

fn message_type_name(msg_ty: &TypePath) -> String {
    msg_ty
        .path
        .segments
        .last()
        .map_or_default(|s| s.ident.to_string())
}

fn mcp_tool_name(actor: &Ident, msg_ty: &TypePath) -> LitStr {
    let name = heck::AsSnakeCase(actor.to_string()).to_string();
    let oper = heck::AsSnakeCase(message_type_name(msg_ty)).to_string();

    LitStr::new(
        &format!("{name}.{oper}"),
        msg_ty.path.segments.last().unwrap().ident.span(),
    )
}

fn type_name(typ: &Type) -> String {
    quote!(#typ).to_string()
}

impl Default for ProtocolSet {
    fn default() -> Self {
        Self {
            http: true,
            mcp: true,
        }
    }
}

impl BehaviorProtocolAttrs {
    pub(super) const fn inherited(actor: ProtocolSet) -> Self {
        Self {
            http: actor.http,
            mcp: actor.mcp,
        }
    }
}
