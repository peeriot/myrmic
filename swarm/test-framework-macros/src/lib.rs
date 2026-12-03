//! The test attribute of `test-framework`, re-exported there as `test_framework::test`; see its
//! docs there.

use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemFn, LitInt, parse_macro_input};

/// See `test_framework::test`.
#[proc_macro_attribute]
pub fn test(args: TokenStream, item: TokenStream) -> TokenStream {
    let mut worker_threads: Option<LitInt> = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("worker_threads") {
            worker_threads = Some(meta.value()?.parse()?);
            Ok(())
        } else {
            Err(meta.error("the only argument is `worker_threads = N`"))
        }
    });
    parse_macro_input!(args with parser);
    let test = parse_macro_input!(item as ItemFn);

    let ItemFn {
        attrs,
        vis,
        sig,
        block,
    } = test;
    if sig.asyncness.is_none() || !sig.inputs.is_empty() {
        return syn::Error::new_spanned(sig, "the test must be an `async fn` without arguments")
            .into_compile_error()
            .into();
    }
    if let syn::ReturnType::Default = sig.output {
        return syn::Error::new_spanned(sig, "the test must return `anyhow::Result<()>`")
            .into_compile_error()
            .into();
    }
    let name = &sig.ident;
    // `__get_test_outcome` takes only an `anyhow::Result<()>`, so another return type doesn't
    // compile
    let output = &sig.output;
    let worker_threads = worker_threads.map(|n| quote!(, worker_threads = #n));
    // The other attributes (e.g. `#[allure_test]`) come before `tokio::test`, as they would on a
    // test written with it, so they see the shape they expect. The test's body becomes a function
    // of its own inside, so `?` and `return` in it work as written.
    quote! {
        #(#attrs)*
        #[::tokio::test(flavor = "multi_thread" #worker_threads)]
        #vis async fn #name() #output {
            async fn test() #output #block
            let (result, failures) = ::test_framework::run_checked(test()).await;
            ::test_framework::__get_test_outcome(result, &failures)
        }
    }
    .into()
}
