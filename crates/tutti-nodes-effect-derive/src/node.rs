//! `#[derive(AudioEffectNode)]`.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, parse_quote};

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let input: DeriveInput = syn::parse2(input)?;
    let name = &input.ident;
    let (_, type_generics, _) = input.generics.split_for_impl();
    let mut generics = input.generics.clone();
    let sample = match input.generics.type_params().next() {
        Some(param) => param.ident.clone(),
        None => {
            let sample: syn::Ident = parse_quote!(SampleType);
            generics.params.push(parse_quote!(#sample));
            sample
        }
    };
    generics
        .make_where_clause()
        .predicates
        .push(parse_quote!(#sample: ::tutti_nodes_effect::tutti_buffers::Float));
    let (impl_generics, _, where_clause) = generics.split_for_impl();
    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics ::tutti_nodes_effect::tutti_graph_node::Node<#sample>
            for #name #type_generics #where_clause
        {
            fn prepare(
                &mut self,
                context: &mut ::tutti_nodes_effect::tutti_graph_node::PrepareContext<'_>,
            ) -> ::core::result::Result<
                (
                    ::tutti_nodes_effect::tutti_graph_node::Declaration,
                    ::std::boxed::Box<dyn ::tutti_nodes_effect::tutti_graph_node::Processor<#sample>>,
                ),
                ::tutti_nodes_effect::tutti_graph_node::PrepareError,
            > {
                ::tutti_nodes_effect::prepare_effect(self, context)
            }
        }
    })
}
