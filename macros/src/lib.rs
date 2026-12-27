//! The derive macro of the [`iskele`](https://docs.rs/iskele) crate. Use it through `iskele`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::spanned::Spanned;
use syn::{
    Data, DeriveInput, Expr, ExprLit, Lit, LitInt, LitStr, Meta, Variant, parse_macro_input,
};

/// Implements `iskele::Problem` for an error enum, and makes it a handler error.
///
/// Every variant needs `#[problem(status = ..., code = "...")]`. The status is
/// 400 to 599. The variant's doc comment becomes the description in the
/// OpenAPI document.
///
/// The client does not see the text of a server error, because it can hold
/// secrets. Add `show_detail` to a variant whose text is safe to show:
/// `#[problem(status = 502, code = "...", show_detail)]`.
#[proc_macro_derive(Problem, attributes(problem))]
pub fn derive_problem(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand(input: &DeriveInput) -> syn::Result<Tokens> {
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "`Problem` can only be derived for an enum",
        ));
    };
    if data.variants.is_empty() {
        return Err(syn::Error::new(
            input.span(),
            "`Problem` needs at least one variant",
        ));
    }

    let mut cases = Vec::new();
    let mut shown = Vec::new();
    for variant in &data.variants {
        let (case, show_detail) = case(variant)?;
        cases.push(case);
        if show_detail {
            shown.push(&variant.ident);
        }
    }
    let shows_detail = (!shown.is_empty()).then(|| {
        quote! {
            fn shows_detail(&self) -> bool {
                ::iskele::Problem::case(self).status < 500
                    || ::std::matches!(self, #(Self::#shown { .. })|*)
            }
        }
    });
    let variants = data.variants.iter().map(|variant| &variant.ident);
    let name = &input.ident;
    let (generics, type_generics, where_clause) = input.generics.split_for_impl();

    Ok(quote! {
        #[automatically_derived]
        impl #generics ::iskele::Problem for #name #type_generics #where_clause {
            fn cases() -> ::std::vec::Vec<::iskele::Case> {
                ::std::vec![#(#cases),*]
            }

            fn case(&self) -> ::iskele::Case {
                match self {
                    #(Self::#variants { .. } => #cases,)*
                }
            }

            #shows_detail
        }

        #[automatically_derived]
        impl #generics ::iskele::axum::response::IntoResponse for #name #type_generics #where_clause {
            fn into_response(self) -> ::iskele::axum::response::Response {
                ::iskele::respond(&self)
            }
        }

        #[automatically_derived]
        impl #generics ::iskele::aide::OperationOutput for #name #type_generics #where_clause {
            type Inner = ::iskele::ProblemDetails;

            fn inferred_responses(
                _: &mut ::iskele::aide::generate::GenContext,
                operation: &mut ::iskele::aide::openapi::Operation,
            ) -> ::std::vec::Vec<(
                ::std::option::Option<::iskele::aide::openapi::StatusCode>,
                ::iskele::aide::openapi::Response,
            )> {
                ::iskele::document(operation, &<Self as ::iskele::Problem>::cases());
                ::std::vec::Vec::new()
            }
        }
    })
}

/// The `Case` expression of one variant, and whether it has `show_detail`.
fn case(variant: &Variant) -> syn::Result<(Tokens, bool)> {
    let mut status: Option<LitInt> = None;
    let mut code: Option<LitStr> = None;
    let mut show_detail = false;
    for attr in &variant.attrs {
        if !attr.path().is_ident("problem") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("status") {
                status = Some(meta.value()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("code") {
                code = Some(meta.value()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("show_detail") {
                show_detail = true;
                Ok(())
            } else {
                Err(meta.error("expected `status`, `code` or `show_detail`"))
            }
        })?;
    }

    let (Some(status), Some(code)) = (status, code) else {
        return Err(syn::Error::new(
            variant.span(),
            "add `#[problem(status = ..., code = \"...\")]` to this variant",
        ));
    };
    if !(400..=599).contains(&status.base10_parse::<u16>()?) {
        return Err(syn::Error::new(
            status.span(),
            "an error status is between 400 and 599",
        ));
    }
    if code.value().is_empty() {
        return Err(syn::Error::new(code.span(), "the code must not be empty"));
    }

    let description = doc_comment(variant);
    let case = quote! {
        ::iskele::Case { status: #status, code: #code, description: #description }
    };
    Ok((case, show_detail))
}

fn doc_comment(variant: &Variant) -> String {
    let lines: Vec<String> = variant
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .filter_map(|attr| match &attr.meta {
            Meta::NameValue(meta) => match &meta.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(text),
                    ..
                }) => Some(text.value().trim().to_owned()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    lines.join(" ").trim().to_owned()
}
