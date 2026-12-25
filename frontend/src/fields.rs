//! Uncontrolled `NodeRef`-synced form inputs immune to 10 Hz telemetry re-renders.
//!
//! Because [`App`](crate::App) re-renders on every incoming WebSocket `Live` update (~10 Hz),
//! Yew's controlled `<input value={...} onchange={...} />` elements forcibly reset `el.value`
//! back to the previous prop on every tick while the user is typing. These components keep the
//! DOM element uncontrolled while focused and synchronize from props only when blurred or when
//! an external change occurs while unfocused.

use web_sys::{HtmlInputElement, HtmlTextAreaElement};
use yew::prelude::*;

fn format_number(val: f64, decimals: Option<usize>, trim_zeros: bool) -> String {
    let Some(d) = decimals else {
        return format!("{val}");
    };
    let s = format!("{val:.d$}");
    if trim_zeros && d > 0 {
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    } else {
        s
    }
}

#[derive(Properties, PartialEq)]
pub struct NumberFieldProps {
    pub value: f64,
    /// Fixed decimal places when formatting from props. `None` uses Rust's default `{val}`.
    #[prop_or(Some(2))]
    pub decimals: Option<usize>,
    /// Trim trailing fractional zeros when `decimals` is `Some(n)` (`n > 0`).
    #[prop_or(false)]
    pub trim_zeros: bool,
    #[prop_or_default]
    pub step: Option<AttrValue>,
    #[prop_or_default]
    pub min: Option<AttrValue>,
    #[prop_or_default]
    pub max: Option<AttrValue>,
    #[prop_or(false)]
    pub disabled: bool,
    /// Called on blur, Enter, or spinner `change` when the draft parses as a finite `f64`.
    pub on_commit: Callback<f64>,
    /// Optional callback fired on every valid keystroke (e.g. live modal footprint preview).
    #[prop_or_default]
    pub on_live: Option<Callback<f64>>,
}

#[function_component(NumberField)]
pub fn number_field(p: &NumberFieldProps) -> Html {
    let node = use_node_ref();
    let focused = use_mut_ref(|| false);
    let dirty = use_mut_ref(|| false);
    let blur_seq = use_state(|| 0u32);
    let formatted = format_number(p.value, p.decimals, p.trim_zeros);

    {
        let node = node.clone();
        let focused = focused.clone();
        let dirty = dirty.clone();
        use_effect_with((formatted, *blur_seq), move |(fmt, _)| {
            if !*focused.borrow() {
                if let Some(el) = node.cast::<HtmlInputElement>() {
                    if el.value() != *fmt {
                        el.set_value(fmt);
                    }
                }
                *dirty.borrow_mut() = false;
            }
        });
    }

    let commit_now = {
        let node = node.clone();
        let dirty = dirty.clone();
        let on_commit = p.on_commit.clone();
        move || {
            if !*dirty.borrow() {
                return;
            }
            *dirty.borrow_mut() = false;
            if let Some(el) = node.cast::<HtmlInputElement>() {
                if let Ok(v) = el.value().trim().parse::<f64>() {
                    if v.is_finite() {
                        on_commit.emit(v);
                    }
                }
            }
        }
    };

    let onfocus = {
        let focused = focused.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = true;
        })
    };

    let oninput = {
        let node = node.clone();
        let dirty = dirty.clone();
        let on_live = p.on_live.clone();
        Callback::from(move |_: InputEvent| {
            *dirty.borrow_mut() = true;
            if let Some(live) = &on_live {
                if let Some(el) = node.cast::<HtmlInputElement>() {
                    if let Ok(v) = el.value().trim().parse::<f64>() {
                        if v.is_finite() {
                            live.emit(v);
                        }
                    }
                }
            }
        })
    };

    let onchange = {
        let dirty = dirty.clone();
        let commit_now = commit_now.clone();
        Callback::from(move |_: Event| {
            *dirty.borrow_mut() = true;
            commit_now();
        })
    };

    let onkeydown = {
        let node = node.clone();
        let commit_now = commit_now.clone();
        Callback::from(move |e: KeyboardEvent| {
            if e.key() == "Enter" {
                commit_now();
                if let Some(el) = node.cast::<HtmlInputElement>() {
                    let _ = el.blur();
                }
            }
        })
    };

    let onblur = {
        let focused = focused.clone();
        let blur_seq = blur_seq.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = false;
            commit_now();
            blur_seq.set(*blur_seq + 1);
        })
    };

    html! {
        <input
            ref={node}
            type="number"
            step={p.step.clone()}
            min={p.min.clone()}
            max={p.max.clone()}
            disabled={p.disabled}
            {onfocus}
            {oninput}
            {onchange}
            {onkeydown}
            {onblur}
        />
    }
}

#[derive(Properties, PartialEq)]
pub struct TextFieldProps {
    pub value: String,
    #[prop_or_default]
    pub placeholder: Option<AttrValue>,
    #[prop_or_default]
    pub maxlength: Option<AttrValue>,
    #[prop_or(false)]
    pub disabled: bool,
    /// When true (default), pressing Enter commits and blurs the field. Set false inside `<form>`.
    #[prop_or(true)]
    pub blur_on_enter: bool,
    #[prop_or_default]
    pub on_commit: Option<Callback<String>>,
    #[prop_or_default]
    pub on_live: Option<Callback<String>>,
}

#[function_component(TextField)]
pub fn text_field(p: &TextFieldProps) -> Html {
    let node = use_node_ref();
    let focused = use_mut_ref(|| false);
    let dirty = use_mut_ref(|| false);
    let blur_seq = use_state(|| 0u32);

    {
        let node = node.clone();
        let focused = focused.clone();
        let dirty = dirty.clone();
        use_effect_with((p.value.clone(), *blur_seq), move |(val, _)| {
            if !*focused.borrow() {
                if let Some(el) = node.cast::<HtmlInputElement>() {
                    if el.value() != *val {
                        el.set_value(val);
                    }
                }
                *dirty.borrow_mut() = false;
            }
        });
    }

    let commit_now = {
        let node = node.clone();
        let dirty = dirty.clone();
        let on_commit = p.on_commit.clone();
        move || {
            if !*dirty.borrow() {
                return;
            }
            *dirty.borrow_mut() = false;
            if let (Some(cb), Some(el)) = (&on_commit, node.cast::<HtmlInputElement>()) {
                cb.emit(el.value());
            }
        }
    };

    let onfocus = {
        let focused = focused.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = true;
        })
    };

    let oninput = {
        let node = node.clone();
        let dirty = dirty.clone();
        let on_live = p.on_live.clone();
        Callback::from(move |_: InputEvent| {
            *dirty.borrow_mut() = true;
            if let (Some(live), Some(el)) = (&on_live, node.cast::<HtmlInputElement>()) {
                live.emit(el.value());
            }
        })
    };

    let onchange = {
        let dirty = dirty.clone();
        let commit_now = commit_now.clone();
        Callback::from(move |_: Event| {
            *dirty.borrow_mut() = true;
            commit_now();
        })
    };

    let onkeydown = {
        let node = node.clone();
        let commit_now = commit_now.clone();
        let blur_on_enter = p.blur_on_enter;
        Callback::from(move |e: KeyboardEvent| {
            if blur_on_enter && e.key() == "Enter" {
                commit_now();
                if let Some(el) = node.cast::<HtmlInputElement>() {
                    let _ = el.blur();
                }
            }
        })
    };

    let onblur = {
        let focused = focused.clone();
        let blur_seq = blur_seq.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = false;
            commit_now();
            blur_seq.set(*blur_seq + 1);
        })
    };

    html! {
        <input
            ref={node}
            type="text"
            placeholder={p.placeholder.clone()}
            maxlength={p.maxlength.clone()}
            disabled={p.disabled}
            {onfocus}
            {oninput}
            {onchange}
            {onkeydown}
            {onblur}
        />
    }
}

#[derive(Properties, PartialEq)]
pub struct TextAreaFieldProps {
    pub value: String,
    #[prop_or(AttrValue::Static("3"))]
    pub rows: AttrValue,
    #[prop_or(false)]
    pub disabled: bool,
    pub on_commit: Callback<String>,
}

#[function_component(TextAreaField)]
pub fn text_area_field(p: &TextAreaFieldProps) -> Html {
    let node = use_node_ref();
    let focused = use_mut_ref(|| false);
    let dirty = use_mut_ref(|| false);
    let blur_seq = use_state(|| 0u32);

    {
        let node = node.clone();
        let focused = focused.clone();
        let dirty = dirty.clone();
        use_effect_with((p.value.clone(), *blur_seq), move |(val, _)| {
            if !*focused.borrow() {
                if let Some(el) = node.cast::<HtmlTextAreaElement>() {
                    if el.value() != *val {
                        el.set_value(val);
                    }
                }
                *dirty.borrow_mut() = false;
            }
        });
    }

    let commit_now = {
        let node = node.clone();
        let dirty = dirty.clone();
        let on_commit = p.on_commit.clone();
        move || {
            if !*dirty.borrow() {
                return;
            }
            *dirty.borrow_mut() = false;
            if let Some(el) = node.cast::<HtmlTextAreaElement>() {
                on_commit.emit(el.value());
            }
        }
    };

    let onfocus = {
        let focused = focused.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = true;
        })
    };

    let oninput = {
        let dirty = dirty.clone();
        Callback::from(move |_: InputEvent| {
            *dirty.borrow_mut() = true;
        })
    };

    let onchange = {
        let commit_now = commit_now.clone();
        Callback::from(move |_: Event| {
            commit_now();
        })
    };

    let onblur = {
        let focused = focused.clone();
        let blur_seq = blur_seq.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = false;
            commit_now();
            blur_seq.set(*blur_seq + 1);
        })
    };

    html! {
        <textarea
            ref={node}
            rows={p.rows.clone()}
            disabled={p.disabled}
            {onfocus}
            {oninput}
            {onchange}
            {onblur}
        />
    }
}

#[derive(Properties, PartialEq)]
pub struct ColorFieldProps {
    pub value: String,
    #[prop_or_default]
    pub class: Classes,
    #[prop_or_default]
    pub title: Option<AttrValue>,
    pub on_commit: Callback<String>,
}

#[function_component(ColorField)]
pub fn color_field(p: &ColorFieldProps) -> Html {
    let node = use_node_ref();
    let focused = use_mut_ref(|| false);
    let blur_seq = use_state(|| 0u32);

    {
        let node = node.clone();
        let focused = focused.clone();
        use_effect_with((p.value.clone(), *blur_seq), move |(val, _)| {
            if !*focused.borrow() {
                if let Some(el) = node.cast::<HtmlInputElement>() {
                    if el.value() != *val {
                        el.set_value(val);
                    }
                }
            }
        });
    }

    let onfocus = {
        let focused = focused.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = true;
        })
    };

    let onchange = {
        let node = node.clone();
        let on_commit = p.on_commit.clone();
        Callback::from(move |_: Event| {
            if let Some(el) = node.cast::<HtmlInputElement>() {
                on_commit.emit(el.value());
            }
        })
    };

    let onblur = {
        let focused = focused.clone();
        let blur_seq = blur_seq.clone();
        Callback::from(move |_: FocusEvent| {
            *focused.borrow_mut() = false;
            blur_seq.set(*blur_seq + 1);
        })
    };

    html! {
        <input
            ref={node}
            type="color"
            class={p.class.clone()}
            title={p.title.clone()}
            {onfocus}
            {onchange}
            {onblur}
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formatting_trims_cleanly() {
        assert_eq!(format_number(120.0, Some(0), false), "120");
        assert_eq!(format_number(120.0, Some(2), true), "120");
        assert_eq!(format_number(0.25, Some(2), true), "0.25");
        assert_eq!(format_number(0.20, Some(2), true), "0.2");
        assert_eq!(format_number(-0.001, Some(2), true), "0");
        assert_eq!(format_number(0.05, Some(3), false), "0.050");
        assert_eq!(format_number(12.5, None, false), "12.5");
    }
}
