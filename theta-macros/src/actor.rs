use proc_macro::TokenStream;
#[cfg(feature = "remote")]
use proc_macro2::Literal;
use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;
use syn::{
    Block, DeriveInput, Expr, ExprClosure, Ident, ImplItem, ItemImpl, LitStr, Pat, Result,
    ReturnType, Stmt, Token, Type, TypePath, Variant,
    fold::{Fold, fold_block, fold_expr, fold_stmt},
    parse_macro_input, parse_quote, parse2,
};

use crate::actor_protocols::{
    BehaviorProtocolAttrs, ProtocolOperation, ProtocolSet, generate_actor_protocol_impls,
    parse_behavior_attrs,
};

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum UuidArg {
    Literal(LitStr),
    Const(Expr),
}

#[derive(Debug, Clone)]
struct ActorArgs {
    uuid: UuidArg,
    protocols: ProtocolSet,
    feature: Option<LitStr>,
    #[allow(dead_code)]
    ts: bool,
}

#[derive(Debug, Clone)]
struct AsyncClosure {
    param_pattern: Pat,
    param_type: TypePath,
    return_type: Option<Type>,
    body: Block,
    protocols: BehaviorProtocolAttrs,
}

pub fn actor_impl(args: TokenStream, src: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as ActorArgs);
    let src_toks = TokenStream2::from(src);

    let src = match parse2::<ItemImpl>(src_toks) {
        Err(err) => return TokenStream::from(err.to_compile_error()),
        Ok(src) => src,
    };

    if let Err(err) = validate_actor_impl_structure(&src) {
        return TokenStream::from(err.to_compile_error());
    }

    match generate_actor_impl(src, &args) {
        Err(err) => TokenStream::from(err.to_compile_error()),
        Ok(toks) => TokenStream::from(toks),
    }
}

pub fn derive_actor_args_impl(src: TokenStream) -> TokenStream {
    let src = parse_macro_input!(src as syn::DeriveInput);

    generate_actor_args_impl(&src).into()
}

fn validate_actor_impl_structure(input: &ItemImpl) -> Result<()> {
    let is_actor = matches!(
        &input.trait_, Some((_bang, path, _for)) if path.segments.last().is_some_and(|s| s.ident == "Actor")
    );

    if !is_actor {
        return Err(syn::Error::new_spanned(
            &input.self_ty,
            "#[actor(...)] must be applied to `impl ::theta::actor::Actor for T { ... }`",
        ));
    }

    for item in &input.items {
        let syn::ImplItem::Const(const_item) = item else {
            continue;
        };

        if !matches!(const_item.ident.to_string().as_str(), "_") {
            continue;
        }

        match &const_item.expr {
            syn::Expr::Block(blk) => {
                validate_closures_in_block(&blk.block)?;
            }
            syn::Expr::Closure(closure) => {
                if closure.asyncness.is_some() {
                    validate_async_closure(closure)?;
                } else {
                    return Err(syn::Error::new_spanned(closure, "Expected async closure"));
                }
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    &const_item.expr,
                    "Expected block expression with async closures or direct async closure",
                ));
            }
        }
    }

    Ok(())
}

fn validate_closures_in_block(block: &Block) -> Result<()> {
    for stmt in &block.stmts {
        let Stmt::Expr(expr, _) = stmt else { continue };

        validate_closure_expr(expr)?;
    }

    Ok(())
}

fn validate_closure_expr(expr: &Expr) -> Result<()> {
    match expr {
        Expr::Closure(closure) => {
            if closure.asyncness.is_some() {
                validate_async_closure(closure)?;
            }
        }
        _ => return Err(syn::Error::new_spanned(expr, "Expected async closures")),
    }

    Ok(())
}

fn validate_async_closure(closure: &ExprClosure) -> Result<()> {
    if closure.inputs.len() != 1 {
        return Err(syn::Error::new_spanned(
            closure,
            "Message handler closure must have exactly one parameter",
        ));
    }

    let param = closure.inputs.first().unwrap();

    validate_param_pattern(param)?;

    Ok(())
}

fn validate_param_pattern(param: &Pat) -> Result<()> {
    match param {
        Pat::Type(pat_type) => {
            let Type::Path(_) = &*pat_type.ty else {
                return Err(syn::Error::new_spanned(
                    pat_type,
                    "Parameter type must be a path type",
                ));
            };

            Ok(())
        }
        Pat::Struct(_) | Pat::TupleStruct(_) => Ok(()),
        _ => Err(syn::Error::new_spanned(
            param,
            "Parameter must be typed or destructuring pattern",
        )),
    }
}

fn generate_actor_args_impl(src: &DeriveInput) -> TokenStream2 {
    let name = &src.ident;
    let expanded = quote! {
        impl ::theta::actor::ActorArgs for #name {
            type Actor = Self;

            fn initialize(
                ctx: ::theta::context::Context<Self::Actor>,
                cfg: &Self,
            ) -> impl ::core::future::Future<Output = Self::Actor> + Send + ::core::panic::UnwindSafe {
                async move {
                    let _ctx = ctx;
                    cfg.clone()
                }
            }
        }
        impl ::core::convert::From <&# name > for # name { fn from(actor : &# name) -> Self { actor
        .clone() } }
    };

    expanded
}

fn generate_actor_impl(mut input: ItemImpl, args: &ActorArgs) -> Result<TokenStream2> {
    let actor_type = extract_actor_type(&input)?;
    let handlers = extract_async_closures_from_impl(&input, args.protocols)?;
    let view = extract_view(&input)?;
    let enum_ident = generate_enum_message_ident(&actor_type);
    let param_types: Vec<&TypePath> = handlers.iter().map(|c| &c.param_type).collect();
    let variants: Vec<Ident> = handlers
        .iter()
        .map(|c| generate_enum_message_variant_ident(&c.param_type, enum_ident.span()))
        .collect();

    let allow_unused = match &args.feature {
        None => quote! {},
        Some(feature) => quote! {
            #[cfg_attr(not(feature = # feature), allow(unused_variables))]
        },
    };

    let ts_dispatch = generate_process_msg_impl(&variants, args.feature.as_ref(), &allow_unused);
    let enum_message = generate_enum_message(&enum_ident, &variants, &param_types)?;
    #[cfg(feature = "remote")]
    let decode_impl = generate_from_tagged_bytes_impl(&enum_ident, &param_types, &variants);
    #[cfg(not(feature = "remote"))]
    let decode_impl = quote! {};
    let msg_impls =
        generate_message_impls(&actor_type, &handlers, args.feature.as_ref(), &allow_unused);
    let into_impls = generate_into_impls(&enum_ident, &param_types, &variants)?;
    let operations: Vec<_> = handlers
        .iter()
        .enumerate()
        .map(|(tag, hdl)| ProtocolOperation {
            message_type: &hdl.param_type,
            return_type: hdl.return_type.as_ref(),
            tag,
            attrs: hdl.protocols,
        })
        .collect();
    let proto_impls = generate_actor_protocol_impls(&actor_type, args.protocols, &operations);
    #[cfg(feature = "ts")]
    let ts_bindings = build_ts_bindings(args, &actor_type, &view, &handlers);
    #[cfg(not(feature = "ts"))]
    let ts_bindings = quote! {};

    input
        .items
        .retain(|it| !matches!(it, ImplItem::Const(c) if c.ident == "_"));

    let hash_check = push_generated_items(
        &mut input,
        &enum_ident,
        &view,
        &actor_type,
        ts_dispatch,
        args,
    )?;

    Ok(quote! {
        # input # enum_message # decode_impl # (# msg_impls) * # (# into_impls) *
        # proto_impls # hash_check # ts_bindings
    })
}

#[cfg(feature = "ts")]
fn build_ts_bindings(
    args: &ActorArgs,
    actor: &Ident,
    view: &TypePath,
    handlers: &[AsyncClosure],
) -> TokenStream2 {
    if !args.ts {
        return quote! {};
    }

    let msgs: Vec<crate::ts::TsMsgInfo> = handlers
        .iter()
        .map(|hdl| crate::ts::TsMsgInfo {
            rust_type_name: hdl
                .param_type
                .path
                .segments
                .last()
                .map_or_default(|s| s.ident.to_string()),
            return_type: hdl.return_type.clone(),
        })
        .collect();

    crate::ts::generate_ts_bindings(actor, view, &msgs)
}

fn push_generated_items(
    input: &mut ItemImpl,
    enum_ident: &Ident,
    view_ty: &TypePath,
    actor_type: &Ident,
    ts_dispatch: TokenStream2,
    args: &ActorArgs,
) -> Result<TokenStream2> {
    let mut has_msg_type = false;
    let mut has_view_type = false;
    let mut has_hash_code = false;
    let mut has_process_msg = false;
    let mut has_impl_id = false;

    for item in &input.items {
        match item {
            ImplItem::Type(attr) if attr.ident == "Msg" => has_msg_type = true,
            ImplItem::Type(attr) if attr.ident == "View" => has_view_type = true,
            ImplItem::Fn(meth) if meth.sig.ident == "hash_code" => has_hash_code = true,
            ImplItem::Fn(meth) if meth.sig.ident == "process_msg" => has_process_msg = true,
            ImplItem::Const(cnst) if cnst.ident == "IMPL_ID" => has_impl_id = true,
            _ => {}
        }
    }

    if !has_msg_type {
        input.items.push(parse_quote!(type Msg = # enum_ident;));
    }

    let hash_assertion = if !has_view_type {
        input.items.push(parse_quote!(type View = # view_ty;));

        quote! {}
    } else if !has_hash_code {
        let hash_fn = generate_hash_code_impl();

        input.items.push(hash_fn);

        quote! {
            const _ : () = { fn _assert_hash < T : ::std::hash::Hash > () {} let _ =
            _assert_hash::<# actor_type >; };
        }
    } else {
        quote! {}
    };

    if !has_process_msg {
        let item_fn: ImplItem = parse2(ts_dispatch)?;

        input.items.push(item_fn);
    }

    if !has_impl_id {
        #[cfg(feature = "remote")]
        {
            let uuid = match &args.uuid {
                UuidArg::Literal(lit) => quote! { ::theta::__private::uuid::uuid!(#lit) },
                UuidArg::Const(expr) => quote! { #expr },
            };

            input.items.push(parse_quote!(
                const IMPL_ID: ::theta::remote::base::ActorTypeId = #uuid;
            ));
        }

        #[cfg(not(feature = "remote"))]
        {
            let _uuid = &args.uuid;
        }
    }

    Ok(hash_assertion)
}

fn extract_actor_type(src: &ItemImpl) -> Result<Ident> {
    let Type::Path(path) = &*src.self_ty else {
        return Err(syn::Error::new_spanned(
            &src.self_ty,
            "Actor type must be a path",
        ));
    };

    let Some(seg) = path.path.segments.last() else {
        return Err(syn::Error::new_spanned(&src.self_ty, "Invalid actor type"));
    };

    Ok(seg.ident.clone())
}

fn extract_async_closures_from_impl(
    input: &ItemImpl,
    protocols: ProtocolSet,
) -> Result<Vec<AsyncClosure>> {
    let mut closures = Vec::new();

    for item in &input.items {
        let syn::ImplItem::Const(const_item) = item else {
            continue;
        };

        if !matches!(const_item.ident.to_string().as_str(), "_") {
            continue;
        }

        let protocols = parse_behavior_attrs(&const_item.attrs, protocols)?;

        match &const_item.expr {
            syn::Expr::Block(blk) => {
                extract_closures_from_block(&blk.block, protocols, &mut closures)?;
            }
            syn::Expr::Closure(closure) => {
                if closure.asyncness.is_some() {
                    let handler = parse_async_closure(closure, protocols)?;

                    closures.push(handler);
                }
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    &const_item.expr,
                    "Expected block expression with async closures or direct async closure",
                ));
            }
        }
    }

    Ok(closures)
}

fn extract_view(src: &ItemImpl) -> Result<TypePath> {
    for item in &src.items {
        let syn::ImplItem::Type(item) = item else {
            continue;
        };

        if item.ident != "View" {
            continue;
        }

        let Type::Path(path) = &item.ty else {
            return Err(syn::Error::new_spanned(
                &item.ty,
                "View must be a path type",
            ));
        };

        return Ok(path.clone());
    }

    Ok(parse_quote!(::theta::base::Nil))
}

fn extract_closures_from_block(
    block: &Block,
    protos: BehaviorProtocolAttrs,
    closures: &mut Vec<AsyncClosure>,
) -> Result<()> {
    for stmt in &block.stmts {
        let Stmt::Expr(expr, _) = stmt else { continue };

        extract_closures_from_expr(expr, protos, closures)?;
    }

    Ok(())
}

fn extract_closures_from_expr(
    expr: &Expr,
    protos: BehaviorProtocolAttrs,
    closures: &mut Vec<AsyncClosure>,
) -> Result<()> {
    match expr {
        Expr::Closure(closure) => {
            if closure.asyncness.is_some() {
                let handler = parse_async_closure(closure, protos)?;

                closures.push(handler);
            }
        }
        _ => {
            return Err(syn::Error::new_spanned(expr, "Expected async closures"));
        }
    }

    Ok(())
}

fn parse_async_closure(
    closure: &ExprClosure,
    protos: BehaviorProtocolAttrs,
) -> Result<AsyncClosure> {
    if closure.inputs.len() != 1 {
        return Err(syn::Error::new_spanned(
            closure,
            "Message handler closure must have exactly one parameter",
        ));
    }

    let param = closure.inputs.first().unwrap();
    let (msg_ty, pat) = extract_type_and_pattern(param)?;

    let ret_ty = match &closure.output {
        ReturnType::Type(_, ret) => Some((**ret).clone()),
        ReturnType::Default => None,
    };

    let body = match &*closure.body {
        Expr::Block(blk) => blk.block.clone(),
        other => parse_quote!({ # other }),
    };

    Ok(AsyncClosure {
        param_pattern: pat,
        param_type: msg_ty,
        return_type: ret_ty,
        body,
        protocols: protos,
    })
}

fn extract_type_and_pattern(param: &Pat) -> Result<(TypePath, Pat)> {
    match param {
        Pat::Type(pat_type) => {
            let Type::Path(path) = &*pat_type.ty else {
                return Err(syn::Error::new_spanned(
                    pat_type,
                    "Parameter type must be a path type",
                ));
            };

            Ok((path.clone(), (*pat_type.pat).clone()))
        }
        Pat::Struct(pat) => Ok((
            TypePath {
                qself: pat.qself.clone(),
                path: pat.path.clone(),
            },
            param.clone(),
        )),
        Pat::TupleStruct(pat) => Ok((
            TypePath {
                qself: pat.qself.clone(),
                path: pat.path.clone(),
            },
            param.clone(),
        )),
        _ => Err(syn::Error::new_spanned(
            param,
            "Parameter must be typed or destructuring pattern",
        )),
    }
}

fn generate_process_msg_impl(
    variants: &[Ident],
    feature: Option<&LitStr>,
    allow_unused: &TokenStream2,
) -> TokenStream2 {
    let match_arms: Vec<_> = variants
        .iter()
        .map(|variant| {
            let on_error = {
                quote! {
                    { return ::theta::__private::tracing::error!("failed to serialize result: {e}");
                    }
                }
            };

            let tell_arm = feature_gated(
                feature,
                quote! {
                    let _ = ::theta::message::Message::< Self >::process(self, ctx, m). await;
                },
            );
            let ask_arm = feature_gated(
                feature,
                quote! {
                    { let any_ret = ::theta::message::Message::< Self >::process_to_any(self, ctx,
                    m). await; let _ = tx.send(any_ret); }
                },
            );
            let forward = feature_gated(feature, quote! {
                let any_ret = ::theta::message::Message::<Self>::process_to_any(self, ctx, m).await;
                if let Some(next) = chain.pop() {
                    let next_k = if forget {
                        ::theta::message::Continuation::ForwardForget(chain)
                    } else {
                        ::theta::message::Continuation::Forward(chain)
                    };
                    let bundled: Box<dyn ::std::any::Any + Send> = Box::new((any_ret, next_k));
                    let _ = next.send(bundled);
                }
            });
            let base_arms = quote! {
                ::theta::message::Continuation::Nil => { { # tell_arm } }
                ::theta::message::Continuation::Reply(tx) => { { # ask_arm } }
                ::theta::message::Continuation::Forward(mut chain) => {
                    let forget = false;
                    # forward
                }
                ::theta::message::Continuation::ForwardForget(mut chain) => {
                    let forget = true;
                    # forward
                }
            };

            let remote_arms = if cfg!(feature = "remote") {
                let reply = feature_gated(
                    feature,
                    quote! {
                        let bytes = match ::theta::message::Message::< Self
                        >::process_to_bytes(self, ctx, peer.clone(), m). await {
                        ::std::result::Result::Err(e) => #
                        on_error::std::result::Result::Ok(bytes) => bytes, }; let _ = reply_tx
                        .send(bytes);
                    },
                );
                let forward = feature_gated(
                    feature,
                    quote! {
                        let bytes = match ::theta::message::Message::< Self
                        >::process_to_bytes(self, ctx, peer.clone(), m). await {
                        ::std::result::Result::Err(e) => #
                        on_error::std::result::Result::Ok(bytes) => bytes, }; if let Err(_) =
                        tx.send(bytes) {
                        ::theta::__private::tracing::error!("failed to send binary forward"); }
                    },
                );

                quote! {
                    ::theta::message::Continuation::BinReply { peer, reply_tx } => { # reply
                    } ::theta::message::Continuation::LocalBinForward { peer, tx } |::
                    theta::message::Continuation::RemoteBinForward { peer, tx } => { #
                    forward }
                }
            } else {
                quote! {}
            };

            quote! {
                # allow_unused Self::Msg::# variant(m) => { match k { # base_arms #
                remote_arms } }
            }
        })
        .collect();

    quote! {
        # allow_unused async fn process_msg(&mut self, ctx : &:: theta::context::Context < Self
        >, msg : Self::Msg, k : ::theta::message::Continuation,) -> () { match msg { # (#
        match_arms) * } }
    }
}

fn generate_enum_message(
    msg_enum: &Ident,
    tags: &[Ident],
    msg_tys: &[&TypePath],
) -> Result<TokenStream2> {
    let defs = generate_enum_message_variants(tags, msg_tys)?;

    Ok(quote! {
        #[allow(non_camel_case_types)] #[derive(Debug, Clone,
        ::theta::__private::serde::Serialize, ::theta::__private::serde::Deserialize)] pub enum
        # msg_enum { # (# defs),* }
    })
}

fn generate_enum_message_ident(name: &Ident) -> Ident {
    syn::Ident::new(&format!("{name}__Msg"), name.span())
}

fn generate_enum_message_variants(
    variants: &[Ident],
    msg_tys: &[&TypePath],
) -> Result<Vec<Variant>> {
    variants
        .iter()
        .zip(msg_tys)
        .map(|(tag, typ)| {
            Ok(parse_quote! {
                # tag(# typ)
            })
        })
        .collect()
}

fn generate_enum_message_variant_ident(typ: &TypePath, span: Span) -> Ident {
    let mut joined = String::new();

    for (idx, seg) in typ.path.segments.iter().enumerate() {
        if idx > 0 {
            joined.push(' ');
        }

        joined.push_str(&seg.ident.to_string());
    }

    let name = format!("__{}", heck::AsUpperCamelCase(&joined));

    syn::Ident::new(&name, span)
}

#[cfg(feature = "remote")]
fn generate_from_tagged_bytes_impl(
    msg_enum: &Ident,
    msg_tys: &[&TypePath],
    variants: &[Ident],
) -> TokenStream2 {
    let decoders: Vec<_> = msg_tys
        .iter()
        .enumerate()
        .map(|(i, typ)| {
            let tag = &variants[i];

            quote! {
                |bytes| ::theta::__private::postcard::from_bytes::<# typ > (bytes).map(|m| #
                msg_enum::# tag(m))
            }
        })
        .collect();
    let decoders = quote! {
        const DESERIALIZE_FNS : &[fn (&[u8]) -> Result <# msg_enum,
        ::theta::__private::postcard::Error >] = &[# (# decoders),*];
    };

    quote! {
        impl ::theta::remote::serde::FromTaggedBytes for # msg_enum { fn from(tag :
        ::theta::remote::base::Tag, bytes : &[u8]) -> Result < Self,
        ::theta::__private::postcard::Error > { # decoders let Some(deserialize_fn) =
        DESERIALIZE_FNS.get(tag as usize) else { return
        Err(::theta::__private::postcard::Error::SerdeDeCustom); }; deserialize_fn(bytes) } }
    }
}

fn generate_message_impls(
    actor: &Ident,
    handlers: &[AsyncClosure],
    feature: Option<&LitStr>,
    allow: &TokenStream2,
) -> Vec<TokenStream2> {
    handlers
        .iter()
        .enumerate()
        .map(|(i, hdl)| generate_single_message_impl(actor, hdl, i, feature, allow))
        .collect()
}

fn generate_single_message_impl(
    actor_ident: &Ident,
    closure: &AsyncClosure,
    index: usize,
    feature: Option<&LitStr>,
    allow_unused: &TokenStream2,
) -> TokenStream2 {
    let param_type = &closure.param_type;
    let msg_pattern = &closure.param_pattern;
    let stmts = replace_self_with_state(&closure.body).stmts;

    let return_type = match &closure.return_type {
        None => quote! {
            ()
        },
        Some(typ) => quote! {
            # typ
        },
    };

    #[cfg(feature = "remote")]
    let tag_const = {
        let idx =
            Literal::u32_suffixed(u32::try_from(index).expect("actor message tag exceeds u32"));

        quote! {
            const TAG : ::theta::remote::base::Tag = # idx;
        }
    };

    #[cfg(not(feature = "remote"))]
    let tag_const = {
        let _ = index;

        quote! {}
    };

    let gated_body = feature_gated(
        feature,
        quote! {
            # (# stmts) *
        },
    );

    quote! {
        impl ::theta::message::Message <# actor_ident > for # param_type { type Return = #
        return_type; # tag_const # allow_unused fn process(state : &mut # actor_ident, ctx : &::
        theta::context::Context <# actor_ident >, # msg_pattern : Self,) -> impl
        ::std::future::Future < Output = Self::Return > + Send { async move { #
        gated_body } } }
    }
}

fn replace_self_with_state(block: &Block) -> Block {
    struct SelfReplacer;

    impl SelfReplacer {
        fn replace_tokens_in_stream(toks: TokenStream2) -> TokenStream2 {
            let mut res = TokenStream2::new();

            let iter = toks.into_iter();

            for tok in iter {
                match tok {
                    TokenTree::Ident(ident) if ident == "self" => {
                        res.extend(std::iter::once(TokenTree::Ident(proc_macro2::Ident::new(
                            "state",
                            ident.span(),
                        ))));
                    }
                    TokenTree::Group(group) => {
                        let stream = Self::replace_tokens_in_stream(group.stream());

                        res.extend(std::iter::once(TokenTree::Group(proc_macro2::Group::new(
                            group.delimiter(),
                            stream,
                        ))));
                    }
                    other => {
                        res.extend(std::iter::once(other));
                    }
                }
            }

            res
        }
    }

    impl Fold for SelfReplacer {
        fn fold_stmt(&mut self, stmt: Stmt) -> Stmt {
            match stmt {
                Stmt::Macro(mut mac) => {
                    mac.mac.tokens = Self::replace_tokens_in_stream(mac.mac.tokens);

                    Stmt::Macro(mac)
                }
                other => fold_stmt(self, other),
            }
        }

        fn fold_expr(&mut self, expr: Expr) -> Expr {
            match expr {
                Expr::Path(mut path) if path.path.is_ident("self") => {
                    path.path = parse_quote!(state);

                    Expr::Path(path)
                }
                Expr::Field(mut field) => {
                    field.base = Box::new(self.fold_expr(*field.base));

                    Expr::Field(field)
                }
                Expr::MethodCall(mut call) => {
                    call.receiver = Box::new(self.fold_expr(*call.receiver));
                    call.args = call.args.into_iter().map(|a| self.fold_expr(a)).collect();

                    Expr::MethodCall(call)
                }
                Expr::Macro(mut mac) => {
                    mac.mac.tokens = Self::replace_tokens_in_stream(mac.mac.tokens);

                    Expr::Macro(mac)
                }
                other => fold_expr(self, other),
            }
        }
    }

    let mut replacer = SelfReplacer;

    fold_block(&mut replacer, block.clone())
}

fn generate_into_impls(
    msg_enum: &Ident,
    msg_tys: &[&TypePath],
    variants: &[Ident],
) -> Result<Vec<TokenStream2>> {
    msg_tys
        .iter()
        .zip(variants)
        .map(|(typ, tag)| {
            Ok(quote! {
                impl From <# typ > for # msg_enum { fn from(msg : # typ) -> Self
                { Self::# tag(msg) } }
            })
        })
        .collect()
}

fn feature_gated(feature: Option<&LitStr>, tok: TokenStream2) -> TokenStream2 {
    if let Some(feature) = feature {
        quote! {
            #[cfg(feature = # feature)] return { # tok }; #[cfg(not(feature = #
            feature))] ::std::unimplemented!("available with '#feature_name' feature")
        }
    } else {
        tok
    }
}

fn generate_hash_code_impl() -> ImplItem {
    parse_quote! {
        fn hash_code(&self) -> u64 { let mut hasher =
        ::theta::__private::ahash::AHasher::default(); ::std::hash::Hash::hash(self, &mut
        hasher); ::std::hash::Hasher::finish(&hasher) }
    }
}

impl syn::parse::Parse for ActorArgs {
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        let uuid = if input.peek(LitStr) {
            UuidArg::Literal(input.parse::<LitStr>()?)
        } else {
            UuidArg::Const(input.parse::<Expr>()?)
        };

        let mut protocols = ProtocolSet::default();
        let mut feature = None;
        let mut ts = false;

        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;

            if input.is_empty() {
                break;
            }

            if !input.peek(Ident) {
                continue;
            }

            let ident: Ident = input.parse()?;

            match ident.to_string().as_str() {
                "http" => protocols.http = true,
                "mcp" => protocols.mcp = true,
                "no_http" => protocols.http = false,
                "no_mcp" => protocols.mcp = false,
                "feature" => {
                    if !input.peek(Token![=]) {
                        return Err(syn::Error::new_spanned(
                            ident,
                            "Expected 'feature = \"name\"'",
                        ));
                    }

                    input.parse::<Token![=]>()?;
                    feature = Some(input.parse::<LitStr>()?);
                }
                "ts" => {
                    ts = true;
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        ident,
                        "Expected 'feature', 'ts', 'http', 'mcp', 'no_http', or 'no_mcp'",
                    ));
                }
            }
        }

        Ok(Self {
            uuid,
            protocols,
            feature,
            ts,
        })
    }
}
