//! `Datum` and `Typed`, read off a type's declaration.
//!
//! A struct is a record and an enum a variant, under the kebab-case names of
//! their fields and arms; a struct of one unnamed field is that field.
//! `#[datum("name")]` gives a field or an arm another name, and
//! `#[datum(optional)]` leaves an `Option` field out when it is `None`.
//! A generic type has the class where its fields do.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use std::collections::HashSet;
use syn::ext::IdentExt as _;
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, Ident, LitStr, Result, Type, parse_macro_input,
    parse_quote,
};

/// The strict codec: a record is encoded with its keys sorted, and decoding
/// refuses a missing, repeated or unknown name.
#[proc_macro_derive(Datum, attributes(datum))]
pub fn datum(input: TokenStream) -> TokenStream {
    let class = quote!(::ral_core::data::datum::Datum);
    expand(input, &class, |shape, _| {
        let (encode, decode) = match shape {
            Shape::Struct(payload) => {
                let (pattern, encode) = payload.encode();
                let encode = quote!(let Self #pattern = self; #encode);
                (encode, payload.decode(&quote!(Self)))
            }
            Shape::Enum(arms) => {
                let labels: Vec<_> = arms.iter().map(|arm| &arm.label).collect();
                let encodes = arms.iter().map(Arm::encode);
                let decodes = arms.iter().map(Arm::decode);
                let decode = quote! {
                    let tags = [#(#labels),*];
                    let (label, payload) = datum::tagged(v, &tags)?;
                    match label {
                        #(#labels => #decodes,)*
                        other => Err(datum::unknown_tag(other, &tags)),
                    }
                };
                (quote!(match self { #(#encodes),* }), decode)
            }
        };
        Ok(quote! {
            fn encode(self) -> ::ral_core::data::FOValue {
                use ::ral_core::data::datum;
                #encode
            }

            fn decode(
                v: &::ral_core::data::FOValue,
            ) -> ::core::result::Result<Self, ::ral_core::fact::DecodeFailure> {
                use ::ral_core::data::datum;
                #decode
            }
        })
    })
}

/// The closed record or variant type at which a program reads the data.
#[proc_macro_derive(Typed)]
pub fn typed(input: TokenStream) -> TokenStream {
    expand(input, &quote!(::ral_core::ty::Typed), |shape, generic| {
        let ty = match shape {
            Shape::Struct(payload) => payload.ty()?,
            Shape::Enum(arms) => {
                let labels = arms.iter().map(|arm| &arm.label);
                let types = arms.iter().map(|arm| arm.payload.ty());
                let types = types.collect::<Result<Vec<_>>>()?;
                quote!(::ral_core::ty::closed_variant(&[#((#labels, #types)),*]))
            }
        };
        // One `static` would serve every instance of a generic type.
        let ty = if generic {
            ty
        } else {
            quote!(::ral_core::memoized_ty!(#ty))
        };
        Ok(quote!(fn ty() -> ::ral_core::ty::Ty { #ty }))
    })
}

/// The instance of `class` whose methods `items` makes from the shape of the
/// type and whether it is generic.
fn expand(
    input: TokenStream,
    class: &Tokens,
    items: impl FnOnce(&Shape<'_>, bool) -> Result<Tokens>,
) -> TokenStream {
    let DeriveInput {
        attrs,
        ident,
        mut generics,
        data,
        ..
    } = parse_macro_input!(input);
    let generic = !generics.params.is_empty();
    let items = unnamed(&attrs)
        .and_then(|()| Shape::of(&ident, &data))
        .and_then(|shape| {
            if generic {
                let bounds = &mut generics.make_where_clause().predicates;
                let fields: Vec<_> = match &data {
                    Data::Struct(data) => data.fields.iter().collect(),
                    Data::Enum(data) => data.variants.iter().flat_map(|arm| &arm.fields).collect(),
                    Data::Union(_) => Vec::new(),
                };
                for ty in fields.iter().map(|field| &field.ty) {
                    bounds.push(parse_quote!(#ty: #class));
                }
            }
            items(&shape, generic)
        });
    let items = match items {
        Ok(items) => items,
        Err(refusal) => return refusal.into_compile_error().into(),
    };
    let (params, args, bounds) = generics.split_for_impl();
    quote!(impl #params #class for #ident #args #bounds { #items }).into()
}

enum Shape<'a> {
    Struct(Payload<'a>),
    Enum(Vec<Arm<'a>>),
}

struct Arm<'a> {
    name: &'a Ident,
    label: LitStr,
    payload: Payload<'a>,
}

/// What a struct or an arm holds.
enum Payload<'a> {
    Unit,
    One(&'a Type),
    Record(Vec<Field<'a>>),
}

struct Field<'a> {
    name: &'a Ident,
    key: LitStr,
    optional: bool,
    ty: &'a Type,
}

impl<'a> Shape<'a> {
    fn of(name: &Ident, data: &'a Data) -> Result<Self> {
        match data {
            Data::Struct(data) => Payload::of(&data.fields).map(Self::Struct),
            Data::Enum(data) => {
                let arms: Vec<_> = data.variants.iter().map(Arm::of).collect::<Result<_>>()?;
                distinct(arms.iter().map(|arm| &arm.label))?;
                Ok(Self::Enum(arms))
            }
            Data::Union(_) => Err(Error::new_spanned(
                name,
                "a union does not say which field it holds",
            )),
        }
    }
}

impl<'a> Arm<'a> {
    fn of(arm: &'a syn::Variant) -> Result<Self> {
        let (label, optional) = spelling(&arm.ident, &arm.attrs)?;
        if optional {
            return Err(Error::new_spanned(arm, "only a field can be left out"));
        }
        Ok(Self {
            name: &arm.ident,
            label,
            payload: Payload::of(&arm.fields)?,
        })
    }

    fn encode(&self) -> Tokens {
        let Self { name, label, .. } = self;
        let (pattern, encode) = self.payload.encode();
        quote!(Self::#name #pattern => datum::tag(#label, Some(#encode)))
    }

    fn decode(&self) -> Tokens {
        let name = self.name;
        let build = quote!(Self::#name);
        match &self.payload {
            Payload::Unit => quote!(datum::bare(label, payload).map(|()| #build)),
            Payload::One(_) => quote!(datum::payload(label, payload).map(#build)),
            record @ Payload::Record(_) => {
                let decode = record.decode(&build);
                quote! {
                    datum::carried(label, payload)
                        .and_then(|v| #decode.map_err(|why| why.payload(label)))
                }
            }
        }
    }
}

impl<'a> Payload<'a> {
    fn of(fields: &'a Fields) -> Result<Self> {
        match fields {
            Fields::Unit => Ok(Self::Unit),
            Fields::Unnamed(all) if all.unnamed.len() == 1 => {
                unnamed(&all.unnamed[0].attrs)?;
                Ok(Self::One(&all.unnamed[0].ty))
            }
            Fields::Unnamed(all) => Err(Error::new_spanned(
                all,
                "name these fields: a record is read by name",
            )),
            Fields::Named(all) => {
                let fields = all.named.iter().filter_map(|field| {
                    let name = field.ident.as_ref()?;
                    Some(spelling(name, &field.attrs).map(|(key, optional)| Field {
                        name,
                        key,
                        optional,
                        ty: &field.ty,
                    }))
                });
                let fields: Vec<Field<'_>> = fields.collect::<Result<_>>()?;
                distinct(fields.iter().map(|field| &field.key))?;
                Ok(Self::Record(fields))
            }
        }
    }

    /// The pattern that binds it, and the encoding of what the pattern binds.
    fn encode(&self) -> (Tokens, Tokens) {
        match self {
            Self::Unit => (quote!(), quote!(datum::Datum::encode(()))),
            Self::One(_) => (quote!((x)), quote!(datum::Datum::encode(x))),
            Self::Record(fields) => {
                let names = fields.iter().map(|field| field.name);
                let entries = fields.iter().map(|field| {
                    let Field { name, key, .. } = field;
                    if field.optional {
                        quote!(#name.map(|x| (#key.into(), datum::Datum::encode(x))))
                    } else {
                        quote!(Some((#key.into(), datum::Datum::encode(#name))))
                    }
                });
                (
                    quote!({ #(#names),* }),
                    quote!(datum::record_map([#(#entries),*].into_iter().flatten().collect())),
                )
            }
        }
    }

    /// `build` of what `v` holds.
    fn decode(&self, build: &Tokens) -> Tokens {
        match self {
            Self::Unit => quote!(datum::Datum::decode(v).map(|()| #build)),
            Self::One(_) => quote!(datum::Datum::decode(v).map(#build)),
            Self::Record(fields) => {
                let keys = fields.iter().map(|field| &field.key);
                let reads = fields.iter().map(|field| {
                    let Field { name, key, .. } = field;
                    if field.optional {
                        quote!(#name: datum::optional_field(v, #key)?)
                    } else {
                        quote!(#name: datum::field(v, #key)?)
                    }
                });
                quote! {
                    datum::exact_keys(v, &[#(#keys),*])
                        .and_then(|()| Ok(#build { #(#reads),* }))
                }
            }
        }
    }

    fn ty(&self) -> Result<Tokens> {
        let of = |ty: &Type| quote!(<#ty as ::ral_core::ty::Typed>::ty());
        match self {
            Self::Unit => Ok(quote!(::ral_core::ty::Ty::unit())),
            Self::One(ty) => Ok(of(ty)),
            Self::Record(fields) => {
                if let Some(field) = fields.iter().find(|field| field.optional) {
                    let why = "a record type says that every field is there";
                    return Err(Error::new_spanned(field.name, why));
                }
                let keys = fields.iter().map(|field| &field.key);
                let types = fields.iter().map(|field| of(field.ty));
                Ok(quote!(::ral_core::ty::closed_record(&[#((#keys, #types)),*])))
            }
        }
    }
}

/// The name of a field or an arm, and whether it is marked optional.
fn spelling(name: &Ident, attrs: &[Attribute]) -> Result<(LitStr, bool)> {
    let (mut given, mut optional) = (None, false);
    for attr in attrs.iter().filter(|attr| is_datum(attr)) {
        match (attr.parse_args::<LitStr>(), attr.parse_args::<Ident>()) {
            (Ok(name), _) if given.is_none() => given = Some(name),
            (_, Ok(word)) if word == "optional" && !optional => optional = true,
            _ => {
                let why = "expected one `#[datum(\"name\")]` or `#[datum(optional)]`";
                return Err(Error::new_spanned(attr, why));
            }
        }
    }
    let kebab = || LitStr::new(&kebab(&name.unraw().to_string()), name.span());
    Ok((given.unwrap_or_else(kebab), optional))
}

fn distinct<'a>(names: impl Iterator<Item = &'a LitStr>) -> Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name.value()) {
            return Err(Error::new_spanned(
                name,
                "two parts of a type have this name",
            ));
        }
    }
    Ok(())
}

/// Refuse an attribute where the data has no name.
fn unnamed(attrs: &[Attribute]) -> Result<()> {
    match attrs.iter().find(|attr| is_datum(attr)) {
        Some(attr) => Err(Error::new_spanned(
            attr,
            "only a named field or an arm of an enum has a name in the data",
        )),
        None => Ok(()),
    }
}

fn is_datum(attr: &Attribute) -> bool {
    attr.path().is_ident("datum")
}

fn kebab(ident: &str) -> String {
    let mut kebab = String::new();
    for c in ident.chars() {
        if c.is_uppercase() && !kebab.is_empty() {
            kebab.push('-');
        }
        kebab.push(if c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
    }
    kebab
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_kebab_case_unless_another_is_given() {
        let arms: DeriveInput = parse_quote! {
            enum E { WellKnown, I32, r#Raw, #[datum("bracket-1")] Bracket1 }
        };
        let Ok(Shape::Enum(arms)) = Shape::of(&arms.ident, &arms.data) else {
            panic!("an enum")
        };
        let labels: Vec<_> = arms.iter().map(|arm| arm.label.value()).collect();
        assert_eq!(labels, ["well-known", "i32", "raw", "bracket-1"]);
    }

    #[test]
    fn what_the_derive_does_not_understand_is_an_error() {
        let known = "expected one `#[datum(\"name\")]` or `#[datum(optional)]`";
        let nameless = "only a named field or an arm of an enum has a name in the data";
        let twice = "two parts of a type have this name";
        let cases: [(DeriveInput, &str); 12] = [
            (
                parse_quote!(
                    struct S {
                        #[datum("a")]
                        #[datum("b")]
                        x: u8,
                    }
                ),
                known,
            ),
            (
                parse_quote!(
                    struct S {
                        x: u8,
                        #[datum("x")]
                        y: u8,
                    }
                ),
                twice,
            ),
            (
                parse_quote!(
                    enum E {
                        A,
                        #[datum("a")]
                        B,
                    }
                ),
                twice,
            ),
            (
                parse_quote!(
                    struct S {
                        #[datum(optionl)]
                        x: Option<u8>,
                    }
                ),
                known,
            ),
            (
                parse_quote!(
                    struct S {
                        #[datum]
                        x: u8,
                    }
                ),
                known,
            ),
            (
                parse_quote!(
                    struct S {
                        #[datum("a", optional)]
                        x: u8,
                    }
                ),
                known,
            ),
            (
                parse_quote!(
                    enum E {
                        #[datum(name = "a")]
                        A,
                    }
                ),
                known,
            ),
            (
                parse_quote!(
                    #[datum("s")]
                    struct S {
                        x: u8,
                    }
                ),
                nameless,
            ),
            (
                parse_quote!(
                    struct S(#[datum("x")] u8);
                ),
                nameless,
            ),
            (
                parse_quote!(
                    enum E {
                        #[datum(optional)]
                        A,
                    }
                ),
                "only a field can be left out",
            ),
            (
                parse_quote!(
                    enum E {
                        A(u8, u8),
                    }
                ),
                "name these fields: a record is read by name",
            ),
            (
                parse_quote!(union U { x: u8 }),
                "a union does not say which field it holds",
            ),
        ];
        for (input, why) in cases {
            let shape = unnamed(&input.attrs).and_then(|()| Shape::of(&input.ident, &input.data));
            assert_eq!(shape.err().map(|e| e.to_string()).as_deref(), Some(why));
        }
        let optional: DeriveInput = parse_quote!(
            struct S {
                #[datum(optional)]
                x: Option<u8>,
            }
        );
        let Ok(Shape::Struct(payload)) = Shape::of(&optional.ident, &optional.data) else {
            panic!("a struct")
        };
        assert!(payload.ty().is_err(), "a ral record has every field");
    }
}
