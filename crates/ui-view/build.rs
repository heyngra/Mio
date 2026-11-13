fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_debug_info(std::env::var_os("CARGO_FEATURE_DEV_TREE").is_some());
    slint_build::compile_with_config("ui/app.slint", config).expect("slint compile");
}
