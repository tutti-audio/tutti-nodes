//! The derives of [`tutti-nodes-effect`], which re-exports them: take them from there.
//!
//! [`tutti-nodes-effect`]: https://docs.rs/tutti-nodes-effect

#![forbid(unsafe_code)]

mod controls;
mod node;

use proc_macro::TokenStream;

/// Derives `EffectControls`: lists the fields of a struct of controls as the ports of an effect
/// node.
///
/// Derive `tutti_param::Controls` beside it. The page of the `EffectControls` trait in
/// `tutti-nodes-effect` says what each field becomes and has examples.
#[proc_macro_derive(EffectControls, attributes(control, controls))]
pub fn effect_controls(input: TokenStream) -> TokenStream {
    controls::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives `Node` for a type that implements `AudioEffectNode`.
///
/// The first type parameter of the type, if it has one, is the sample type. The page of the
/// `AudioEffectNode` trait in `tutti-nodes-effect` has an example.
#[proc_macro_derive(AudioEffectNode)]
pub fn audio_effect_node(input: TokenStream) -> TokenStream {
    node::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
