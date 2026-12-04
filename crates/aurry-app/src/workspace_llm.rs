//! 工作区 · 大模型接口预设、自定义接口管理与连通性/模型能力探测

use aurry_proto::{
    CustomLlmEndpoint, LlmConfig, LlmProviderPreset, LlmProviderSavedProfile, LlmWireFormat,
    ProbedModelInfo, WorkbenchAction, format_token_count_short,
};
use gpui_kit::*;

use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 将当前输入框中正在编辑的名称/端点/模型写回 `cfg` 对应槽位（内置预设或自定义接口）
    fn stash_active_llm_inputs_into(&self, cfg: &mut LlmConfig, cx: &Context<Self>) {
        let cur_url = self.control.llm_base_url_input.read(cx).value().trim().to_string();
        let cur_model = self.control.llm_model_input.read(cx).value().trim().to_string();
        if let Some(active_id) = cfg.active_custom_endpoint_id.clone() {
            let cur_name = self
                .control.llm_custom_name_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
                if !cur_name.is_empty() {
                    ep.name = cur_name;
                }
                if !cur_url.is_empty() {
                    ep.base_url = cur_url.clone();
                }
                if !cur_model.is_empty() {
                    ep.model = cur_model.clone();
                }
            }
            if !cur_url.is_empty() {
                cfg.base_url = cur_url;
            }
            if !cur_model.is_empty() {
                cfg.model = cur_model;
            }
        } else {
            let prev_key = cfg.provider.key().to_string();
            let saved_prev_url = if cur_url.is_empty() {
                cfg.base_url.clone()
            } else {
                cur_url
            };
            let saved_prev_model = if cur_model.is_empty() {
                cfg.model.clone()
            } else {
                cur_model
            };
            if !saved_prev_url.is_empty() || !saved_prev_model.is_empty() {
                cfg.provider_profiles.insert(
                    prev_key,
                    LlmProviderSavedProfile {
                        base_url: saved_prev_url,
                        model: saved_prev_model,
                    },
                );
            }
        }
    }

    /// 偏好页一键切换内置模型预设（切换不同供应商时自动记忆当前自定义或内置配置）
    pub(crate) fn select_llm_preset(
        &mut self,
        preset: LlmProviderPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        if cfg.active_custom_endpoint_id.is_none() && cfg.provider == preset {
            return;
        }
        self.stash_active_llm_inputs_into(&mut cfg, cx);

        cfg.active_custom_endpoint_id = None;
        cfg.provider = preset;
        if let Some(remembered) = cfg.provider_profiles.get(preset.key()).cloned() {
            cfg.base_url = if remembered.base_url.trim().is_empty() {
                preset.default_base_url().to_string()
            } else {
                remembered.base_url
            };
            cfg.model = if remembered.model.trim().is_empty() {
                preset.default_model().to_string()
            } else {
                remembered.model
            };
        } else {
            cfg.base_url = preset.default_base_url().to_string();
            cfg.model = preset.default_model().to_string();
        }
        let url_copy = cfg.base_url.clone();
        let model_copy = cfg.model.clone();
        self.control.llm_custom_name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.control.llm_base_url_input
            .update(cx, |s, cx| s.set_value(url_copy, window, cx));
        self.control.llm_model_input
            .update(cx, |s, cx| s.set_value(model_copy, window, cx));
        self.control.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.control.llm_test_status = None;
        self.control.llm_probe_report = None;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 新增自定义名称大模型接口（支持不限个数，独立端点/模型/协议/钥匙串密钥）
    pub(crate) fn add_custom_llm_endpoint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        self.stash_active_llm_inputs_into(&mut cfg, cx);

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let next_idx = cfg.custom_endpoints.len() + 1;
        let new_ep = CustomLlmEndpoint {
            id: format!("ep_{}_{}", now_ms, next_idx),
            name: format!("自定义接口 {}", next_idx),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            wire_format: LlmWireFormat::OpenAiCompat,
        };
        let ep_id = new_ep.id.clone();
        let ep_name = new_ep.name.clone();
        let ep_url = new_ep.base_url.clone();
        let ep_model = new_ep.model.clone();

        cfg.custom_endpoints.push(new_ep);
        cfg.active_custom_endpoint_id = Some(ep_id);
        cfg.provider = LlmProviderPreset::CustomOpenAi;
        cfg.base_url = ep_url.clone();
        cfg.model = ep_model.clone();

        self.control.llm_custom_name_input.update(cx, |s, cx| {
            s.set_value(ep_name, window, cx);
            s.focus(window, cx);
        });
        self.control.llm_base_url_input
            .update(cx, |s, cx| s.set_value(ep_url, window, cx));
        self.control.llm_model_input
            .update(cx, |s, cx| s.set_value(ep_model, window, cx));
        self.control.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.control.llm_test_status = None;
        self.control.llm_probe_report = None;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已新增自定义大模型接口，请填写名称、端点与模型后保存", cx);
    }

    /// 切换至指定的自定义名称大模型接口
    pub(crate) fn select_custom_llm_endpoint(
        &mut self,
        endpoint_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        if cfg.active_custom_endpoint_id.as_deref() == Some(endpoint_id.as_str()) {
            return;
        }
        self.stash_active_llm_inputs_into(&mut cfg, cx);
        let Some(ep) = cfg
            .custom_endpoints
            .iter()
            .find(|e| e.id == endpoint_id)
            .cloned()
        else {
            return;
        };
        cfg.active_custom_endpoint_id = Some(ep.id);
        cfg.provider = LlmProviderPreset::CustomOpenAi;
        cfg.base_url = ep.base_url.clone();
        cfg.model = ep.model.clone();

        self.control.llm_custom_name_input
            .update(cx, |s, cx| s.set_value(ep.name, window, cx));
        self.control.llm_base_url_input
            .update(cx, |s, cx| s.set_value(ep.base_url, window, cx));
        self.control.llm_model_input
            .update(cx, |s, cx| s.set_value(ep.model, window, cx));
        self.control.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.control.llm_test_status = None;
        self.control.llm_probe_report = None;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 切换当前自定义接口的线缆协议（OpenAI 兼容 / Anthropic / Gemini）
    pub(crate) fn set_active_custom_wire_format(
        &mut self,
        fmt: LlmWireFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        self.stash_active_llm_inputs_into(&mut cfg, cx);
        let Some(active_id) = cfg.active_custom_endpoint_id.clone() else {
            return;
        };
        if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
            ep.wire_format = fmt;
        }
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
    }

    /// 删除指定自定义大模型接口并清理其专属钥匙串密钥
    pub(crate) fn delete_custom_llm_endpoint(
        &mut self,
        endpoint_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        let removed_name = cfg
            .custom_endpoints
            .iter()
            .find(|e| e.id == endpoint_id)
            .map(|e| e.name.clone())
            .unwrap_or_else(|| "自定义接口".into());
        cfg.custom_endpoints.retain(|e| e.id != endpoint_id);

        let clear_key = format!("custom:{}", endpoint_id);
        self.apply_action(
            WorkbenchAction::ClearLlmApiKey {
                provider_key: clear_key,
            },
            "用户",
            window,
            cx,
        );

        if cfg.active_custom_endpoint_id.as_deref() == Some(endpoint_id.as_str()) {
            if let Some(next_ep) = cfg.custom_endpoints.last().cloned() {
                cfg.active_custom_endpoint_id = Some(next_ep.id);
                cfg.provider = LlmProviderPreset::CustomOpenAi;
                cfg.base_url = next_ep.base_url.clone();
                cfg.model = next_ep.model.clone();
                self.control.llm_custom_name_input
                    .update(cx, |s, cx| s.set_value(next_ep.name, window, cx));
            } else {
                cfg.active_custom_endpoint_id = None;
                cfg.provider = LlmProviderPreset::DeepSeek;
                cfg.base_url = LlmProviderPreset::DeepSeek.default_base_url().to_string();
                cfg.model = LlmProviderPreset::DeepSeek.default_model().to_string();
                self.control.llm_custom_name_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
            let u = cfg.base_url.clone();
            let m = cfg.model.clone();
            self.control.llm_base_url_input
                .update(cx, |s, cx| s.set_value(u, window, cx));
            self.control.llm_model_input
                .update(cx, |s, cx| s.set_value(m, window, cx));
            self.control.llm_api_key_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.control.llm_test_status = None;
            self.control.llm_probe_report = None;
        }

        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(format!("已删除自定义接口「{}」", removed_name), cx);
    }

    /// 显式按需将当前供应商的端点与模型名恢复为官方默认推荐值
    pub(crate) fn reset_current_llm_preset_defaults(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        if cfg.active_custom_endpoint_id.is_some() {
            return;
        }
        let preset = cfg.provider;
        cfg.base_url = preset.default_base_url().to_string();
        cfg.model = preset.default_model().to_string();
        cfg.provider_profiles.remove(preset.key());
        let url_copy = cfg.base_url.clone();
        let model_copy = cfg.model.clone();
        self.control.llm_base_url_input
            .update(cx, |s, cx| s.set_value(url_copy, window, cx));
        self.control.llm_model_input
            .update(cx, |s, cx| s.set_value(model_copy, window, cx));
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已恢复当前供应商默认端点与推荐模型", cx);
    }

    /// 偏好页保存当前模型连接配置与可选新 API Key（同时支持内置预设与自定义名称接口）
    pub(crate) fn save_llm_config_from_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg: LlmConfig = self.snapshot.settings.llm_config.clone();
        let name_val = self
            .control.llm_custom_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let url_val = self.control.llm_base_url_input.read(cx).value().trim().to_string();
        let model_val = self.control.llm_model_input.read(cx).value().trim().to_string();
        let raw_key = self.control.llm_api_key_input.read(cx).value().trim().to_string();
        if !url_val.is_empty() {
            cfg.base_url = url_val.clone();
        }
        if !model_val.is_empty() {
            cfg.model = model_val.clone();
        }
        if let Some(active_id) = cfg.active_custom_endpoint_id.clone() {
            if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
                if !name_val.is_empty() {
                    ep.name = name_val;
                }
                ep.base_url = cfg.base_url.clone();
                ep.model = cfg.model.clone();
            }
        } else {
            cfg.provider_profiles.insert(
                cfg.provider.key().to_string(),
                LlmProviderSavedProfile {
                    base_url: cfg.base_url.clone(),
                    model: cfg.model.clone(),
                },
            );
        }
        let key_opt = if raw_key.is_empty() {
            None
        } else {
            Some(raw_key)
        };
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: key_opt,
            },
            "用户",
            window,
            cx,
        );
        self.control.llm_api_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.show_ephemeral_toast("模型引擎配置已保存", cx);
    }

    /// 从探测结果清单中一键点选模型（自动填充模型名、持久化配置，并同步实测上下文窗口）
    pub(crate) fn select_probed_llm_model(
        &mut self,
        info: ProbedModelInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.snapshot.settings.llm_config.clone();
        cfg.model = info.id.clone();
        cfg.context_window_tokens = if info.source.contains("实测") {
            info.context_window.unwrap_or(0)
        } else {
            0
        };
        if let Some(active_id) = cfg.active_custom_endpoint_id.clone() {
            if let Some(ep) = cfg.custom_endpoints.iter_mut().find(|e| e.id == active_id) {
                ep.model = cfg.model.clone();
            }
        } else {
            cfg.provider_profiles.insert(
                cfg.provider.key().to_string(),
                LlmProviderSavedProfile {
                    base_url: cfg.base_url.clone(),
                    model: cfg.model.clone(),
                },
            );
        }
        let ctx_short = format_token_count_short(cfg.effective_context_window());
        self.control.llm_model_input
            .update(cx, |s, cx| s.set_value(info.id.clone(), window, cx));
        if let Some(ref mut rep) = self.control.llm_probe_report {
            rep.active_model = info.clone();
        }
        self.agent.agent_model_menu_open = false;
        self.apply_action(
            WorkbenchAction::UpdateLlmConfig {
                config: cfg,
                api_key: None,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            format!("已切换模型：{}（上下文 {}）", info.id, ctx_short),
            cx,
        );
    }

    /// 偏好页异步「一键探测模型与连通」（真实拉取模型清单 + 窗口元数据 + 连通延迟）
    pub(crate) fn run_llm_connectivity_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_llm_config_from_inputs(window, cx);
        self.control.llm_testing = true;
        self.control.llm_test_status = None;
        cx.notify();

        let kernel = self.kernel.clone();
        let rx = self.agent.agent_runtime.spawn_llm_probe(kernel.clone());
        cx.spawn_in(window, async move |this, cx| {
            match rx.await {
                Ok(result) => {
                    let next_snap = kernel.snapshot().await.ok();
                    let _ = this.update_in(cx, |this, win, cx| {
                        this.control.llm_testing = false;
                        match result {
                            Ok(report) => {
                                let status_line =
                                    format!("{} · {} ms", report.summary, report.latency_ms);
                                this.control.llm_test_status = Some((true, status_line));
                                if this.snapshot.settings.llm_config.context_window_tokens == 0
                                    && report.active_model.source.contains("实测")
                                    && let Some(real_ctx) = report.active_model.context_window
                                {
                                    let mut next_cfg = this.snapshot.settings.llm_config.clone();
                                    next_cfg.context_window_tokens = real_ctx;
                                    this.apply_action(
                                        WorkbenchAction::UpdateLlmConfig {
                                            config: next_cfg,
                                            api_key: None,
                                        },
                                        "用户",
                                        win,
                                        cx,
                                    );
                                }
                                this.control.llm_probe_report = Some(report);
                            }
                            Err(err) => {
                                this.control.llm_test_status = Some((false, err));
                            }
                        }
                        if let Some(snap) = next_snap {
                            this.snapshot = snap;
                        }
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        this.control.llm_testing = false;
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}
