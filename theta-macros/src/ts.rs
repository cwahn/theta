//! TypeScript/WASM binding generation for actors.
//!
//! # Output when `#[actor]` specifies `ts`
//! - `typescript_custom_section` with TS type definitions
//! - `{Actor}Ref` wasm-bindgen class (send primitives, prep, `initStream`)
//! - Free functions for spawning, lookup (local or remote), and binding
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, Type, TypePath};

/// Information about a single message handler needed for TS generation.
pub struct TsMsgInfo {
    /// The Rust message type name (e.g. `SendMessage`)
    pub rust_type_name: String,
    /// Whether this handler has a return type (ask pattern)
    pub return_type: Option<Type>,
}

/// Generate actor bindings for the macro output on `wasm32` with `ts`.
pub fn generate_ts_bindings(
    actor_ident: &Ident,
    view_type: &TypePath,
    msg_infos: &[TsMsgInfo],
) -> TokenStream {
    let actor_name = actor_ident.to_string();
    let ref_ident = format_ident!("{}Ref", actor_ident);
    let msg_enum = format_ident!("{}__TsMsg", actor_ident);
    let mod_ident = format_ident!("__ts_{}", actor_ident);
    let ts_types = generate_ts_type_section(&actor_name, &ref_ident, view_type, msg_infos);
    let ts_msg_enum = generate_ts_msg_enum(&msg_enum, msg_infos);
    let ref_class = generate_ref_class(actor_ident, &ref_ident, &msg_enum, msg_infos);
    let free_fns = generate_free_functions(actor_ident, &ref_ident);
    let actor_impl = generate_ts_actor_impl(actor_ident, &ref_ident);

    quote! {
        #[cfg(all(feature = "ts", target_arch = "wasm32"))] #[allow(non_snake_case,
        unused_must_use)] mod # mod_ident { use super::*; use ::theta_ts::prelude::*; # ts_types
        # ts_msg_enum # ref_class # free_fns } #[cfg(all(feature = "ts", target_arch =
        "wasm32"))] pub use # mod_ident::# ref_ident; #[cfg(all(feature = "ts", target_arch =
        "wasm32"))] # actor_impl
    }
}

/// Check if the type is `()` (unit type).
fn is_unit_type(typ: &Type) -> bool {
    let Type::Tuple(tuple) = typ else {
        return false;
    };

    tuple.elems.is_empty()
}

fn json_escape(val: &str) -> String {
    val.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Generate the `typescript_custom_section` with TS type definitions.
fn generate_ts_type_section(
    actor_name: &str,
    ref_ident: &Ident,
    view_type: &TypePath,
    msg_infos: &[TsMsgInfo],
) -> TokenStream {
    let view_ts = crate::ts_type::rust_type_to_ts_from_path(view_type);
    let msg_variants: Vec<String> = msg_infos
        .iter()
        .map(|i| format!("{{ {0}: {0} }}", i.rust_type_name))
        .collect();

    let msg_union = if msg_variants.is_empty() {
        "never".to_string()
    } else {
        msg_variants.join(" | ")
    };

    let ret_entries: Vec<String> = msg_infos
        .iter()
        .map(|i| {
            let r = match &i.return_type {
                Some(ty) if !is_unit_type(ty) => crate::ts_type::rust_type_to_ts_string(ty),
                _ => "void".to_string(),
            };

            format!("  {}: {};", i.rust_type_name, r)
        })
        .collect();
    let returns_body = ret_entries.join("\n");
    let ref_name = ref_ident.to_string();
    let msg_meta: Vec<String> = msg_infos
        .iter()
        .map(|i| {
            let r = match &i.return_type {
                Some(ty) if !is_unit_type(ty) => crate::ts_type::rust_type_to_ts_string(ty),
                _ => "void".to_string(),
            };

            format!(
                "{{\"name\":\"{}\",\"payloadType\":\"{}\",\"returnType\":\"{}\"}}",
                json_escape(&i.rust_type_name),
                json_escape(&i.rust_type_name),
                json_escape(&r)
            )
        })
        .collect();
    let actor_meta = format!(
        "// @theta-actor {{\"name\":\"{}\",\"refName\":\"{}\",\"viewName\":\"{}View\",\"messages\":[{}]}}",
        json_escape(actor_name),
        json_escape(&ref_name),
        json_escape(actor_name),
        msg_meta.join(",")
    );
    let ref_iface = format!(
        "\nexport interface {ref_name} {{\n  prep(): Promise<{actor_name}View | null>;\n  initStream(callback: (state: {actor_name}View) => void): Promise<void>;\n}}\n"
    );
    let ts_section = format!(
        r"
{actor_meta}

export type {actor_name}Msg = {msg_union};

export interface {actor_name}Returns {{
{returns_body}
}}

export type {actor_name}View = {view_ts};

export interface {actor_name} {{
  readonly Msg: {actor_name}Msg;
  readonly Returns: {actor_name}Returns;
  readonly View: {actor_name}View;
}}
{ref_iface}",
    );

    quote! {
        #[wasm_bindgen(typescript_custom_section)] const _ : &'static str = # ts_section;
    }
}

/// Generate an externally tagged `{Actor}__TsMsg` enum for JS interop.
fn generate_ts_msg_enum(msg_enum: &Ident, msgs: &[TsMsgInfo]) -> TokenStream {
    if msgs.is_empty() {
        return quote! {};
    }

    let variants: Vec<TokenStream> = msgs
        .iter()
        .map(|info| {
            let name = format_ident!("{}", info.rust_type_name);

            quote! {
                # name(# name)
            }
        })
        .collect();

    quote! {
        #[derive(::theta_ts::prelude::serde::Deserialize)] #[allow(non_camel_case_types)] enum #
        msg_enum { # (# variants),* }
    }
}

/// Generate the `{Actor}Ref` wasm-bindgen class.
fn generate_forget_arms(msg_enum: &Ident, msgs: &[TsMsgInfo]) -> Vec<TokenStream> {
    msgs.iter()
        .map(|info| {
            let variant = format_ident!("{}", info.rust_type_name);

            quote! {
                # msg_enum::# variant(inner) => self.inner.send(inner).forget()
                .map_err(|e| wasm_bindgen::JsError::new(&format!("Send failed: {e}")))
            }
        })
        .collect()
}

fn generate_await_arms(msg_enum: &Ident, msgs: &[TsMsgInfo]) -> Vec<TokenStream> {
    msgs.iter()
        .map(|info| {
            let variant = format_ident!("{}", info.rust_type_name);

            let is_void = match &info.return_type {
                None => true,
                Some(ty) => is_unit_type(ty),
            };

            if is_void {
                quote! {
                    # msg_enum::# variant(inner) => { let request = self.inner
                    .send(inner); match timeout { __ThetaTimeout::None => request.no_timeout().
                    await, __ThetaTimeout::Duration(duration) => request.timeout(duration). await, }
                    .map_err(|e| wasm_bindgen::JsError::new(&format!("Send failed: {e}"))) ?;
                    Ok(wasm_bindgen::JsValue::UNDEFINED) }
                }
            } else {
                let o = info.return_type.as_ref().unwrap();

                quote! {
                    # msg_enum::# variant(inner) => { let request = self.inner
                    .send(inner); let result : # o = match timeout { __ThetaTimeout::None
                    => request.no_timeout(). await, __ThetaTimeout::Duration(duration) => request
                    .timeout(duration). await, } .map_err(|e|
                    wasm_bindgen::JsError::new(&format!("Send failed: {e}"))) ?;
                    ::theta::ts::to_js_value(&result) }
                }
            }
        })
        .collect()
}

fn generate_send_methods(
    ref_name: &Ident,
    msg_enum: &Ident,
    awaits: &[TokenStream],
) -> TokenStream {
    quote! {
        enum __ThetaTimeout { None, Duration(::std::time::Duration), } impl # ref_name { async fn
        __theta_send_await(&self, msg : wasm_bindgen::JsValue, timeout : __ThetaTimeout,) ->
        ::std::result::Result < wasm_bindgen::JsValue, wasm_bindgen::JsError > { let ts_msg : #
        msg_enum = ::theta::ts::from_js_value(msg) ?; match ts_msg { # (#
        awaits) * } } }
    }
}

fn generate_exported_send_methods(msg_enum: &Ident, forgets: &[TokenStream]) -> TokenStream {
    quote! {
        #[wasm_bindgen(skip_typescript, js_name = "__thetaSendForget")] pub fn
        __theta_send_forget(&self, msg : wasm_bindgen::JsValue) -> ::std::result::Result < (),
        wasm_bindgen::JsError > { let ts_msg : # msg_enum =
        ::theta::ts::from_js_value(msg) ?; match ts_msg { # (# forgets),* } }
        #[wasm_bindgen(skip_typescript, js_name = "__thetaSendNoTimeout")] pub async fn
        __theta_send_no_timeout(&self, msg : wasm_bindgen::JsValue) -> ::std::result::Result <
        wasm_bindgen::JsValue, wasm_bindgen::JsError > { self.__theta_send_await(msg,
        __ThetaTimeout::None). await } #[wasm_bindgen(skip_typescript, js_name =
        "__thetaSendTimeoutMillis")] pub async fn __theta_send_timeout_millis(&self, msg :
        wasm_bindgen::JsValue, ms : f64) -> ::std::result::Result < wasm_bindgen::JsValue,
        wasm_bindgen::JsError > { self.__theta_send_await(msg,
        __ThetaTimeout::Duration(::std::time::Duration::from_millis(ms as u64))). await }
        #[wasm_bindgen(skip_typescript, js_name = "__thetaSendTimeoutSecs")] pub async fn
        __theta_send_timeout_secs(&self, msg : wasm_bindgen::JsValue, secs : f64) ->
        ::std::result::Result < wasm_bindgen::JsValue, wasm_bindgen::JsError > { self
        .__theta_send_await(msg, __ThetaTimeout::Duration(::std::time::Duration::from_secs(secs as
        u64))). await }
        #[wasm_bindgen(skip_typescript, js_name = "__thetaSendTimeoutMicros")] pub async fn
        __theta_send_timeout_micros(&self, msg: wasm_bindgen::JsValue, us: f64) ->
        Result<wasm_bindgen::JsValue, wasm_bindgen::JsError> {
            self.__theta_send_await(msg, __ThetaTimeout::Duration(::std::time::Duration::from_micros(us as u64))).await
        }
    }
}

fn generate_ref_class(
    actor: &Ident,
    ref_name: &Ident,
    msg_enum: &Ident,
    msgs: &[TsMsgInfo],
) -> TokenStream {
    let (sends, exports) = if msgs.is_empty() {
        (TokenStream::new(), TokenStream::new())
    } else {
        (
            generate_send_methods(ref_name, msg_enum, &generate_await_arms(msg_enum, msgs)),
            generate_exported_send_methods(msg_enum, &generate_forget_arms(msg_enum, msgs)),
        )
    };

    quote! {
        #sends #[wasm_bindgen] pub struct # ref_name { inner : ActorRef <# actor >, }
        impl #ref_name {
            async fn __theta_subscribe(&self) -> Result<::theta::monitor::UpdateRx<#actor>, wasm_bindgen::JsError> {
                let (tx, rx) = ::theta_ts::prelude::theta_flume::unbounded_anonymous();
                #[cfg(feature = "remote")]
                self.inner.monitor(tx).await.map_err(|e| wasm_bindgen::JsError::new(&format!("Monitor failed: {e}")))?;
                #[cfg(not(feature = "remote"))]
                self.inner.monitor_local(tx).map_err(|e| wasm_bindgen::JsError::new(&format!("Monitor failed: {e}")))?;
                Ok(rx)
            }
        }
        #[wasm_bindgen] impl # ref_name { #[wasm_bindgen(getter)] pub fn id(&self) -> String { self
        .inner.id().to_string() } #exports #[wasm_bindgen] pub async fn
        prep(&self) -> Result < wasm_bindgen::JsValue, wasm_bindgen::JsError > {
        let rx = self.__theta_subscribe().await?; match rx.recv(). await {
        Some(::theta::monitor::Update::State(view)) => { ::theta::ts::to_js_value(&view) } _ =>
        Ok(wasm_bindgen::JsValue::NULL), } } #[wasm_bindgen(js_name = "initStream")] pub async fn
        init_stream(&self, callback : js_sys::Function) -> Result < (), wasm_bindgen::JsError > {
        let rx = self.__theta_subscribe().await?;
        ::theta_ts::prelude::wasm_bindgen_futures::spawn_local(async move { while let Some(update) =
        rx.recv(). await { match update { ::theta::monitor::Update::State(view) => { let Ok(js_val)
        = ::theta::ts::to_js_value(&view) else { continue; }; let _ = callback
        .call1(&wasm_bindgen::JsValue::NULL, &js_val,); } ::theta::monitor::Update::Status(_status)
        => {} } } }); Ok(()) } } impl ::theta::ts::TsActorRef <# actor > for # ref_name { fn
        from_ref(actor_ref : ActorRef <# actor >) -> Self { Self { inner : actor_ref } } fn
        inner_ref(&self) -> ActorRef <# actor > { self.inner.clone() } fn from_js_value(val :
        wasm_bindgen::JsValue) -> Result < Self, wasm_bindgen::JsValue > { < Self as
        wasm_bindgen::convert::TryFromJsValue >::try_from_js_value(val) } } impl # ref_name { pub
        fn from_ref(actor_ref : ActorRef <# actor >) -> Self { < Self as
        ::theta::ts::TsActorRef <# actor >>::from_ref(actor_ref) } }
    }
}

fn generate_ts_actor_impl(actor: &Ident, ref_name: &Ident) -> TokenStream {
    quote! {
        impl ::theta::ts::TsActor for # actor { type WasmRef = # ref_name; }
    }
}

/// Generate free functions for spawning, local or remote lookup, and binding.
fn generate_free_functions(actor: &Ident, ref_name: &Ident) -> TokenStream {
    let spawn_fn = format_ident!("spawn{}", actor);
    let lookup = format_ident!("lookup{}", actor);
    let local = format_ident!("lookup{}Local", actor);
    let bind_fn = format_ident!("bind{}", actor);

    quote! {
        #[wasm_bindgen(js_name = # spawn_fn)] pub fn # spawn_fn(args : wasm_bindgen::JsValue) ->
        Result <# ref_name, wasm_bindgen::JsError > { let actor_args : # actor =
        serde_wasm_bindgen::from_value(args).map_err(|e|
        wasm_bindgen::JsError::new(&format!("Invalid args: {e}"))) ?; let actor_ref = root_ctx()
        .spawn(actor_args); Ok(# ref_name::from_ref(actor_ref)) } #[wasm_bindgen(js_name = #
        local)] pub fn # local(name : &str) -> Result <# ref_name,
        wasm_bindgen::JsError > { let actor_ref = ActorRef::<# actor >::lookup_local(name)
        .map_err(|e| wasm_bindgen::JsError::new(&format!("Lookup failed: {e}"))) ?; Ok(#
        ref_name::from_ref(actor_ref)) } #[wasm_bindgen(js_name = # bind_fn)] pub fn # bind_fn(name
        : &str, handle : &# ref_name) -> Result < (), wasm_bindgen::JsError > { root_ctx()
        .bind(name, handle.inner.clone()).map_err(|e|
        wasm_bindgen::JsError::new(&format!("Bind failed: {e}"))) } #[cfg(feature = "remote")]
        #[wasm_bindgen(js_name = # lookup)] pub async fn # lookup(url : &str) -> Result <#
        ref_name, wasm_bindgen::JsError > { let actor_ref = ActorRef::<# actor >::lookup(url)
        . await .map_err(|e| wasm_bindgen::JsError::new(&format!("Lookup failed: {e}"))) ?; Ok(#
        ref_name::from_ref(actor_ref)) }
    }
}
