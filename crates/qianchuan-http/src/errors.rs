mod diagnostic;
pub use diagnostic::*;
pub fn api_text(category: &str) -> (&'static str, &'static str) {
    match category {
        "auth" => (
            "访问凭证未通过校验。",
            "核对当前授权状态，凭证失效时在工具箱重新走官方授权。",
        ),
        "permission" => (
            "平台拒绝了该接口的操作权限。",
            "在开放平台核对应用权限点和当前投放户的授权范围。",
        ),
        "forbidden" => (
            "平台拒绝访问，原因尚未明确。",
            "核对应用与接口权限、IP 白名单及平台访问限制。",
        ),
        "rate_limit" => ("平台限制了请求频率。", "等待平台限流结束后重试。"),
        "quota" => ("平台返回额度限制。", "在开放平台核对应用额度及恢复时间。"),
        "invalid_input" => ("平台拒绝了请求参数。", "核对必填项、格式及所选范围后重试。"),
        "service" => (
            "平台服务暂未完成请求。",
            "稍后重试，持续异常时检查平台服务状态。",
        ),
        _ => ("平台未完成此次请求。", "按错误码核对官方文档中的接口条件。"),
    }
}
fn stages(key: &str) -> Option<&'static str> {
    Some(match key {
        "catalog" => "读取在售商品",
        "accounts" => "读取本款可选抖音号",
        "lookup" => "核对商品及抖音号的现有计划",
        "product_view" => "读取商品视图",
        "background" => "连接专用浏览器",
        "draft" => "核对计划草稿",
        "publish" => "发布计划",
        "receipt" => "核对发布回执",
        "pause" => "核对暂停结果",
        "roi" => "核对计划 ROI",
        "repair" => "核对原计划补号",
        "import" => "读取商品或计划表",
        "naming" => "生成计划名称",
        _ => return None,
    })
}
fn hard_recovery(key: &str) -> Option<&'static str> {
    Some(match key {
        "browser_closed" => {
            "重新打开工具箱专用窗口，核对原广告账户后手动继续；已有提交记录先核对回执。"
        }
        "material_scope_unverified" => {
            "核对视频库仍属于本款商品和所选抖音号，关闭无关面板后手动继续。"
        }
        "draft_identity_mismatch" => "核对草稿中的完整商品 ID，返回原商品的草稿后重新预览。",
        "author_grant_required" => "在千川核对该抖音号对本款商品的投放授权，授权可用后仅重试本款。",
        _ => return None,
    })
}
fn read_recovery(key: &str) -> Option<&'static str> {
    Some(match key {
        "browser_timeout" => {
            "专用浏览器尚未返回结果。已提交的计划只核对回执，未提交的商品会有限重试。"
        }
        "navigation_timeout" => "官方页面加载超时。保留当前批次和账号，稍候重试未提交的商品。",
        "navigation_failed" => "官方页面暂时加载失败。核对网络后继续未完成的商品。",
        "draft_read_unverified" => {
            "本款草稿的控件或回读字段尚未齐全，将有限重试；不会跳过发布前核对。"
        }
        "material_read_unverified" => {
            "本款当前抖音号的视频库仍在加载，将有限重试；不会把未读完的列表当作没有视频。"
        }
        _ => return None,
    })
}
fn picker_recovery(key: &str) -> Option<&'static str> {
    Some(match key {
        "product_unavailable" => "查看本款商品在当前投放户的不可选原因，恢复可投后重试本款。",
        "product_no_match" => "核对本款的商品 ID 和投放户，可在条件变更后单独重试。",
        "product_search_unverified" => {
            "工具尚未核实选品结果。可重试未完成的商品，已读成功的款会保留。"
        }
        "picker_service_error" => {
            "千川选品服务暂时无法返回结果。待官方页面恢复后继续未完成的商品。"
        }
        "author_picker_unverified" => "已定位本款商品，抖音号列表尚未读全。可单独重试本款。",
        _ => return None,
    })
}
