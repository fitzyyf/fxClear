//! 实机联网集成验证（默认不随测试套件运行，需显式 --ignored 执行；绝不执行任何安装/卸载）

#[test]
#[ignore = "联网实机验证：查询真实 Homebrew 与 Apple softwareupdate"]
fn live_brew_search_curated_and_softwareupdate_parse() {
    // 1. 全市场搜索真实关键词
    let res = fxcore::brew_market::search_brew_market("ffmpeg");
    assert!(res.is_ok(), "真实 brew 搜索 ffmpeg 必须成功: {:?}", res.err());
    let items = res.unwrap();
    println!("RAW RETURNED {} ITEMS, first 15: {:?}", items.len(), items.iter().take(15).map(|i| (&i.kind, &i.token, &i.title)).collect::<Vec<_>>());
    assert!(!items.is_empty(), "ffmpeg 搜索结果不能为空");
    assert!(items.iter().any(|i| i.token == "ffmpeg" || i.token.contains("ffmpeg")), "结果中应包含 ffmpeg 相关包");
    println!("ffmpeg 搜索命中 {} 项，前 3 项: {:?}", items.len(),
        items.iter().take(3).map(|i| format!("{:?}:{} v{} (installed={})", i.kind, i.token, i.version, i.is_installed)).collect::<Vec<_>>());

    // 2. 精选目录真实加载
    let curated = fxcore::brew_market::load_curated_packages();
    assert!(curated.len() >= 90);
    let disabled_n = curated.iter().filter(|i| i.disabled).count();
    let installed_n = curated.iter().filter(|i| i.is_installed).count();
    println!("精选目录 {} 款加载成功：已安装 {} 款，官方停用 {} 款", curated.len(), installed_n, disabled_n);
    assert!(disabled_n == 0, "精选目录里不应有官方 disabled 的包（已由验证脚本筛除）: {:?}",
        curated.iter().filter(|i| i.disabled).map(|i| &i.token).collect::<Vec<_>>());

    // 3. 系统更新真实缓存查询（--no-scan 秒级）与历史读取
    let cached = fxcore::system_update::scan_softwareupdate_cached();
    assert!(cached.is_ok(), "softwareupdate --no-scan 必须成功: {:?}", cached.err());
    let (mv, mb) = fxcore::system_update::current_macos_versions();
    let sv = fxcore::system_update::current_safari_version();
    let hist = fxcore::system_update::read_update_history();
    println!("当前系统: macOS {} ({}) Safari {}; 缓存待更新 {} 项; 历史 {} 条: {:?}", mv, mb, sv, cached.unwrap().len(), hist.len(), hist);
    assert!(mv != "未知" && !hist.is_empty(), "应能读到系统版本与至少 1 条历史更新记录");
}
