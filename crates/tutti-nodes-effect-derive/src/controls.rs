//! `#[derive(EffectControls)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::parse::ParseStream;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Expr, Field, Fields, Ident, Token, Type};

#[cfg(test)]
mod tests;

/// What `#[control(..)]` says of a number.
struct Control {
    law: Ident,
    range: Expr,
    is_per_frame: bool,
}

const EXPECTED_CONTROL_SYNTAX: &str = "write #[control(Linear, LOW..=HIGH)]";
const NEEDS_RANGE: &str = "a control needs its range: #[control(Linear, LOW..=HIGH)]";
const UNKNOWN_WORD_AFTER_RANGE: &str = "expected `per_frame` or nothing after the range";
const UNKNOWN_LAW: &str = "expected `Linear`, `Octaves` or `Decibels`";
const RANGE_IS_REVERSED: &str = "the low end of this range is above its high end";
const SKIP_BELONGS_IN_CONTROLS: &str =
    "`skip` goes in `#[controls(skip)]`, which `Controls` and `EffectControls` both read";
const LAW_BELONGS_IN_CONTROL: &str =
    "`#[controls(..)]` takes `skip` alone: the law and range of a control go in `#[control(..)]`";
const SKIPPED_FIELD_HAS_CONTROL: &str =
    "a field left out by `#[controls(skip)]` has no `#[control(..)]`";
const BARE_FLOAT_CONTROL: &str = "a control has a unit: use a `Param<U>` with a unit of `tutti-units`, \
     such as `Gain`, `Db` or `Normalized`, and say its law and its range";
const CONTROL_ON_NON_NUMBER: &str = "`#[control(..)]` goes on a `Param<U>` or a `Vec<Param<U>>`";

fn parse(input: ParseStream<'_>) -> syn::Result<Control> {
    let law: Ident = input.parse()?;
    if law == "skip" {
        return Err(syn::Error::new(law.span(), SKIP_BELONGS_IN_CONTROLS));
    }
    if input.is_empty() {
        return Err(input.error(NEEDS_RANGE));
    }
    input.parse::<Token![,]>()?;
    let mut rest = Punctuated::<Expr, Token![,]>::parse_terminated(input)?.into_iter();
    let range = rest.next().ok_or_else(|| input.error(NEEDS_RANGE))?;
    // Any expression of a range does, so a word in its place is the one slip to name.
    if matches!(&range, Expr::Path(path) if path.path.is_ident("per_frame")) {
        return Err(syn::Error::new(range.span(), NEEDS_RANGE));
    }
    let mut is_per_frame = false;
    for word in rest {
        if !matches!(&word, Expr::Path(path) if path.path.is_ident("per_frame")) || is_per_frame {
            return Err(syn::Error::new(word.span(), UNKNOWN_WORD_AFTER_RANGE));
        }
        is_per_frame = true;
    }
    let name = match law.to_string().as_str() {
        "Linear" => "LinearLaw",
        "Octaves" => "OctaveLaw",
        "Decibels" => "DecibelLaw",
        _ => return Err(syn::Error::new(law.span(), UNKNOWN_LAW)),
    };
    Ok(Control {
        law: Ident::new(name, law.span()),
        range,
        is_per_frame,
    })
}

/// Whether `expression` is a literal, a constant, or `new` of such, so that a `const` can hold it
/// outside the node.
fn is_constant(expression: &Expr) -> bool {
    let is_named_constant = |path: &syn::Path| {
        path.segments.last().is_some_and(|last| {
            let name = last.ident.to_string();
            name.chars().any(|c| c.is_ascii_uppercase())
                && !name.chars().any(|c| c.is_ascii_lowercase())
        }) && !path.segments.iter().any(|segment| segment.ident == "Self")
    };
    match expression {
        Expr::Lit(_) => true,
        // A unit's own `-` is not `const`; a literal's is.
        Expr::Unary(unary) => matches!(&*unary.expr, Expr::Lit(_)),
        Expr::Paren(paren) => is_constant(&paren.expr),
        Expr::Path(path) => path.qself.is_none() && is_named_constant(&path.path),
        Expr::Call(call) => {
            matches!(&*call.func, Expr::Path(path) if path.qself.is_none()
                && !path.path.segments.iter().any(|segment| segment.ident == "Self")
                && path.path.segments.last().is_some_and(|last| last.ident == "new"))
                && call.args.iter().all(is_constant)
        }
        _ => false,
    }
}

/// The check, made when the crate compiles, that a range of constants is not reversed.
fn constant_range_check(range: &Expr) -> Option<TokenStream> {
    let Expr::Range(range) = range else {
        return None;
    };
    let (low, high) = (range.start.as_deref()?, range.end.as_deref()?);
    (is_constant(low) && is_constant(high)).then(|| {
        quote_spanned!(high.span()=>
            const _: () = assert!((#low).get() <= (#high).get(), #RANGE_IS_REVERSED);
        )
    })
}

/// Whether `ty` is written `f32` or `f64`.
fn is_bare_float(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.is_ident("f32") || path.path.is_ident("f64"))
}

/// Whether the field has `#[controls(skip)]`, the attribute `Controls` reads.
fn is_skipped(field: &Field) -> syn::Result<bool> {
    let mut is_skipped = false;
    for attribute in &field.attrs {
        if attribute.path().is_ident("controls") {
            let word = attribute.parse_args::<Ident>();
            if !word.is_ok_and(|word| word == "skip") {
                return Err(syn::Error::new_spanned(attribute, LAW_BELONGS_IN_CONTROL));
            }
            is_skipped = true;
        }
    }
    Ok(is_skipped)
}

fn control_attribute(field: &Field) -> syn::Result<Option<Control>> {
    let mut found = None;
    for attribute in &field.attrs {
        if attribute.path().is_ident("control") {
            if found.is_some() {
                return Err(syn::Error::new_spanned(
                    attribute,
                    "one `#[control(..)]` a field",
                ));
            }
            if !matches!(attribute.meta, syn::Meta::List(_)) {
                return Err(syn::Error::new_spanned(attribute, EXPECTED_CONTROL_SYNTAX));
            }
            found = Some(attribute.parse_args_with(parse)?);
        }
    }
    Ok(found)
}

/// The `T` of a `name<T>`.
fn type_argument(ty: &Type, name: &str) -> Option<Type> {
    let Type::Path(path) = ty else { return None };
    let last = path.path.segments.last()?;
    if last.ident != name {
        return None;
    }
    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return None;
    };
    match arguments.args.first()? {
        syn::GenericArgument::Type(ty) => Some(ty.clone()),
        _ => None,
    }
}

/// The pieces of the generated code, one entry a field.
#[derive(Default)]
struct GeneratedFields {
    port_listing: Vec<TokenStream>,
    value_fields: Vec<TokenStream>,
    values: Vec<TokenStream>,
    read: Vec<TokenStream>,
    port_index_fields: Vec<TokenStream>,
    port_indices: Vec<TokenStream>,
    modulation_fields: Vec<TokenStream>,
    modulations: Vec<TokenStream>,
    range_checks: Vec<TokenStream>,
}

impl GeneratedFields {
    fn add(&mut self, field: &Field) -> syn::Result<()> {
        let is_skipped = is_skipped(field)?;
        let control = control_attribute(field)?;
        if is_skipped {
            return match control {
                Some(_) => Err(syn::Error::new(field.span(), SKIPPED_FIELD_HAS_CONTROL)),
                None => Ok(()),
            };
        }
        let name = field.ident.as_ref().expect("a named field has a name");
        let visibility = &field.vis;
        let ty = &field.ty;
        let effect = quote!(::tutti_nodes_effect);
        let next = quote!({
            let index = *next;
            *next += 1;
            index
        });
        let element = type_argument(ty, "Vec").and_then(|ty| type_argument(&ty, "Param"));
        let single = type_argument(ty, "Param");
        let optional = type_argument(ty, "Option").and_then(|ty| type_argument(&ty, "Param"));
        let is_list = element.is_some();
        let is_optional = optional.is_some();
        let value = element.or(single).or(optional);
        // Said here once: left to the bounds of the generated code, it is one error for each use,
        // none of which names a unit.
        if let Some(value) = &value
            && is_bare_float(value)
        {
            return Err(syn::Error::new(value.span(), BARE_FLOAT_CONTROL));
        }
        let Some(value) = value else {
            if control.is_some() {
                return Err(syn::Error::new(ty.span(), CONTROL_ON_NON_NUMBER));
            }
            let group = quote_spanned!(ty.span()=> <#ty as #effect::EffectControls>);
            self.port_listing
                .push(quote!(#group::list_ports(&self.#name, rate, list);));
            self.value_fields
                .push(quote_spanned!(name.span()=> #visibility #name: #group::Values));
            self.values.push(quote!(#name: #group::values(&self.#name)));
            self.read
                .push(quote!(#group::read_values(&mut values.#name, from);));
            self.port_index_fields
                .push(quote!(#visibility #name: #group::PortIndices));
            self.port_indices
                .push(quote!(#name: #group::port_indices(&self.#name, next)));
            self.modulation_fields
                .push(quote_spanned!(name.span()=> #[allow(dead_code)] #visibility #name: #group::Modulations<'s, F>));
            self.modulations
                .push(quote!(#name: #group::modulations(&port_indices.#name, source)));
            return Ok(());
        };

        self.range_checks.extend(
            control
                .as_ref()
                .and_then(|control| constant_range_check(&control.range)),
        );
        // One port, for the parameter `param`.
        let port = |param: TokenStream| match &control {
            Some(Control {
                law,
                range,
                is_per_frame,
                // The law is named, so that one that does not fit is refused by its own name.
            }) => quote_spanned!(law.span()=> #effect::PortList::number::<#effect::#law, _>(
                list,
                #effect::require_number_param(#param),
                #effect::#law,
                #range,
                #is_per_frame,
            );),
            // No attribute: a choice, which has no input. A number without one does not compile.
            None => quote_spanned!(value.span()=> #effect::PortList::choice(
                list,
                #effect::require_choice_param(#param),
            );),
        };
        let read = match &control {
            Some(_) => quote!(from.number()),
            None => quote!(from.choice()),
        };
        let is_per_frame = control.as_ref().is_some_and(|control| control.is_per_frame);
        if is_list {
            let port = port(quote!(param));
            self.port_listing
                .push(quote!(for param in &self.#name { #port }));
            self.value_fields
                .push(quote_spanned!(name.span()=> #visibility #name: ::std::vec::Vec<#value>));
            self.values
                .push(quote!(#name: self.#name.iter().map(|param| param.load()).collect()));
            self.read
                .push(quote!(for value in &mut values.#name { *value = #read; }));
            self.port_index_fields
                .push(quote!(#visibility #name: ::std::vec::Vec<usize>));
            self.port_indices
                .push(quote!(#name: self.#name.iter().map(|_| #next).collect()));
            if is_per_frame {
                self.modulation_fields.push(
                    quote_spanned!(name.span()=> #visibility #name: #effect::ModulationList<'s, F>),
                );
                self.modulations
                    .push(quote!(#name: #effect::ModulationList::new(&port_indices.#name, source)));
            }
        } else if is_optional {
            let port = port(quote!(param));
            self.port_listing
                .push(quote!(if let ::core::option::Option::Some(param) = &self.#name { #port }));
            self.value_fields.push(
                quote_spanned!(name.span()=> #visibility #name: ::core::option::Option<#value>),
            );
            self.values
                .push(quote!(#name: self.#name.as_ref().map(|param| param.load())));
            self.read.push(
                quote!(if let ::core::option::Option::Some(value) = &mut values.#name { *value = #read; }),
            );
            self.port_index_fields
                .push(quote!(#visibility #name: ::core::option::Option<usize>));
            self.port_indices
                .push(quote!(#name: self.#name.as_ref().map(|_| #next)));
            if is_per_frame {
                self.modulation_fields.push(
                    quote!(#visibility #name: ::core::option::Option<#effect::Modulation<'s, F>>),
                );
                self.modulations.push(
                    quote!(#name: port_indices.#name.map(|index| source.modulation_at_port(index))),
                );
            }
        } else {
            self.port_listing.push(port(quote!(&self.#name)));
            self.value_fields
                .push(quote_spanned!(name.span()=> #visibility #name: #value));
            self.values.push(quote!(#name: self.#name.load()));
            self.read.push(quote!(values.#name = #read;));
            self.port_index_fields
                .push(quote!(#visibility #name: usize));
            self.port_indices.push(quote!(#name: #next));
            if is_per_frame {
                self.modulation_fields.push(
                    quote_spanned!(name.span()=> #visibility #name: #effect::Modulation<'s, F>),
                );
                self.modulations
                    .push(quote!(#name: source.modulation_at_port(port_indices.#name)));
            }
        }
        Ok(())
    }
}

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let input: DeriveInput = syn::parse2(input)?;
    let name = &input.ident;
    let refuse = |why: &str| {
        Err(syn::Error::new(
            name.span(),
            format!("`{name}` cannot derive EffectControls: {why}"),
        ))
    };
    if !input.generics.params.is_empty() {
        return refuse("a struct of controls has no generic parameters");
    }
    let Data::Struct(data) = &input.data else {
        return refuse("only the named fields of a struct name controls");
    };
    let Fields::Named(fields) = &data.fields else {
        return refuse("only the named fields of a struct name controls");
    };
    if let Some(attribute) = input
        .attrs
        .iter()
        .find(|attribute| attribute.path().is_ident("control"))
    {
        return Err(syn::Error::new_spanned(attribute, CONTROL_ON_NON_NUMBER));
    }
    let mut generated = GeneratedFields::default();
    for field in &fields.named {
        generated.add(field)?;
    }
    let GeneratedFields {
        port_listing,
        value_fields,
        values,
        read,
        port_index_fields,
        port_indices,
        modulation_fields,
        modulations,
        range_checks,
    } = generated;
    let visibility = &input.vis;
    let values_name = format_ident!("{name}Values");
    let port_indices_name = format_ident!("{name}PortIndices");
    let modulations_name = format_ident!("{name}Modulations");
    let values_doc = format!("The values of [`{name}`], under its names.");
    let places_doc = format!("Which port each control of [`{name}`] is.");
    let modulations_doc =
        format!("The modulation inputs of the `per_frame` controls of [`{name}`].");
    let effect = quote!(::tutti_nodes_effect);
    // No `dead_code` allowed on the values and the modulations: a control that the effect never
    // reads is then warned of.
    Ok(quote! {
        #(#range_checks)*

        #[doc = #values_doc]
        #[allow(missing_docs, missing_debug_implementations)]
        #visibility struct #values_name { #(#value_fields,)* }

        #[doc = #places_doc]
        #[doc(hidden)]
        #[allow(missing_docs, missing_debug_implementations, dead_code)]
        #visibility struct #port_indices_name { #(#port_index_fields,)* }

        #[doc = #modulations_doc]
        #[allow(missing_docs, missing_debug_implementations)]
        #visibility struct #modulations_name<'s, F: #effect::tutti_buffers::Float> {
            #(#modulation_fields,)*
            #[allow(dead_code)]
            samples: ::core::marker::PhantomData<&'s F>,
        }

        #[automatically_derived]
        impl #effect::EffectControls for #name {
            type Values = #values_name;
            type PortIndices = #port_indices_name;
            type Modulations<'s, F: #effect::tutti_buffers::Float> = #modulations_name<'s, F>;

            #[allow(unused_variables)]
            fn list_ports<L: #effect::PortList>(
                &self,
                rate: #effect::tutti_units::SampleRate,
                list: &mut L,
            ) {
                #(#port_listing)*
            }

            fn values(&self) -> #values_name {
                #values_name { #(#values,)* }
            }

            #[allow(unused_variables)]
            fn read_values(values: &mut #values_name, from: &mut #effect::ValuesInOrder<'_>) {
                #(#read)*
            }

            #[allow(unused_variables)]
            fn port_indices(&self, next: &mut usize) -> #port_indices_name {
                #port_indices_name { #(#port_indices,)* }
            }

            #[allow(unused_variables)]
            fn modulations<'s, F: #effect::tutti_buffers::Float>(
                port_indices: &'s #port_indices_name,
                source: #effect::ModulationSource<'s, F>,
            ) -> #modulations_name<'s, F> {
                #modulations_name {
                    #(#modulations,)*
                    samples: ::core::marker::PhantomData,
                }
            }
        }
    })
}
