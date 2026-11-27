use gpui::ParentElement;
use gpui::{
    AnyElement, App, Asset, AssetSource, Hsla, ImageCacheError, IntoElement, ObjectFit,
    RenderImage, SharedString, Styled, StyledImage, Svg, div, img, px, svg,
};
use std::{
    borrow::Cow,
    fs::File,
    io::{Cursor, Read},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

macro_rules! outline {
    ($($path:literal),+ $(,)?) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="#fff" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">"##,
            $(r#"<path d=""#, $path, r#""/>"#,)+
            "</g></svg>"
        )
    };
}

pub(crate) struct IconAssets;

impl AssetSource for IconAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let data = match path {
            "mark.svg" => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#fff" d="M2 4h5l5 11L18 4h4L12 22z"/><path fill="#fff" opacity=".55" d="M10 4h5l-3 6z"/></svg>"##
            }
            "folder.svg" => outline!(
                "M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"
            ),
            "folder-open.svg" => outline!(
                "M3 18V7a2 2 0 0 1 2-2h5l2 2h6a2 2 0 0 1 2 2v2",
                "M3 18l3-7h15a1 1 0 0 1 1 1.4l-3 6A2 2 0 0 1 17 20H5a2 2 0 0 1-2-2z"
            ),
            "branch.svg" => outline!(
                "M6 8v8m3 3h2a7 7 0 0 0 7-7V8",
                "M9 5a3 3 0 1 1-6 0 3 3 0 0 1 6 0zm12 0a3 3 0 1 1-6 0 3 3 0 0 1 6 0zM9 19a3 3 0 1 1-6 0 3 3 0 0 1 6 0z"
            ),
            "extensions.svg" => {
                outline!("M3 3h7v7H3zm11 11h7v7h-7zM3 14h7v7H3zm14.5-12 4.5 4.5-4.5 4.5L13 6.5z")
            }
            "views.svg" => outline!(
                "M3 5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
                "M3 9h18m-11 0v12"
            ),
            "settings.svg" => outline!(
                "m9 4 1-2h4l1 2 2 1 2-.2 2 3.4-1.2 1.8v3l1.2 1.8-2 3.4-2-.2-2 1-1 2h-4l-1-2-2-1-2 .2-2-3.4L4.2 13v-3L3 8.2l2-3.4L7 5z",
                "M15.2 11.5a3.2 3.2 0 1 1-6.4 0 3.2 3.2 0 0 1 6.4 0z"
            ),
            "split.svg" => outline!(
                "M3 5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
                "M12 3v18"
            ),
            "terminal.svg" => outline!(
                "M3 6a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
                "m7 9 3 3-3 3m6 0h4"
            ),
            "sun.svg" => outline!(
                "M17 12a5 5 0 1 1-10 0 5 5 0 0 1 10 0z",
                "M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19m0-14-1.5 1.5m-11 11L5 19"
            ),
            "moon.svg" => outline!("M20.5 15A9 9 0 0 1 9 3.5 9 9 0 1 0 20.5 15z"),
            "search.svg" => outline!("M16 10a6 6 0 1 1-12 0 6 6 0 0 1 12 0zm-1.5 4.5L20 20"),
            "plus.svg" => outline!("M12 5v14M5 12h14"),
            "close.svg" => outline!("m6 6 12 12M18 6 6 18"),
            "minus.svg" => outline!("M5 12h14"),
            "expand.svg" => outline!("M13 5h6v6M11 19H5v-6M19 5l-6 6m-8 8 6-6"),
            "restore.svg" => outline!("M20 10h-6V4M4 14h6v6m4-10 6-6M4 20l6-6"),
            "right.svg" => outline!("m9 6 6 6-6 6"),
            "down.svg" => outline!("m6 9 6 6 6-6"),
            "file.svg" => outline!(
                "M5 4a1 1 0 0 1 1-1h8l5 5v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1z",
                "M14 3v6h5"
            ),
            "code.svg" => outline!("m8 6-6 6 6 6m8-12 6 6-6 6m-3-14-2 16"),
            "braces.svg" => outline!(
                "M9 3H7a2 2 0 0 0-2 2v4a3 3 0 0 1-3 3 3 3 0 0 1 3 3v4a2 2 0 0 0 2 2h2m6-18h2a2 2 0 0 1 2 2v4a3 3 0 0 0 3 3 3 3 0 0 0-3 3v4a2 2 0 0 1-2 2h-2"
            ),
            "document.svg" => outline!(
                "M5 4a1 1 0 0 1 1-1h8l5 5v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1z",
                "M9 11h6m-6 4h6"
            ),
            "alert.svg" => outline!("M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zm0-13v5m0 3v.1"),
            "package.svg" => outline!("m12 3 9 5v8l-9 5-9-5V8z", "m3 8 9 5 9-5m-9 5v8M7.5 5.5l9 5"),
            "refresh.svg" => outline!("M20 10a8 8 0 1 0-.8 6M20 4v6h-6"),
            "play.svg" => outline!("m8 4 12 8-12 8z"),
            "stop.svg" => outline!("M6 6h12v12H6z"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(data.as_bytes())))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub(super) fn icon(path: &'static str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

#[derive(Clone, Hash)]
pub(super) enum ExtensionLogo {
    Registry(String),
    Installed {
        root: PathBuf,
        icon: PathBuf,
        version: String,
    },
}

pub(super) fn extension_logo(logo: Option<ExtensionLogo>, tint: Hsla) -> AnyElement {
    let placeholder = move || {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(icon("package.svg", 20., tint))
            .into_any_element()
    };
    let Some(logo) = logo else {
        return div()
            .size(px(34.))
            .flex_shrink_0()
            .child(placeholder())
            .into_any_element();
    };
    img(move |window: &mut gpui::Window, cx: &mut App| {
        window.use_asset::<ExtensionLogoAsset>(&logo, cx)
    })
    .size(px(34.))
    .flex_shrink_0()
    .object_fit(ObjectFit::Contain)
    .with_loading(placeholder)
    .with_fallback(placeholder)
    .into_any_element()
}

struct ExtensionLogoAsset;

impl Asset for ExtensionLogoAsset {
    type Source = ExtensionLogo;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: ExtensionLogo,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move { Ok(load_extension_logo(source)?) }
    }
}

fn load_extension_logo(source: ExtensionLogo) -> anyhow::Result<Arc<RenderImage>> {
    const MAX_ICON_BYTES: usize = 512 * 1024;
    let mut bytes = Vec::new();
    match source {
        ExtensionLogo::Registry(url) => {
            let url = url::Url::parse(&url)?;
            anyhow::ensure!(
                url.scheme() == "https"
                    && url.host_str() == Some("open-vsx.org")
                    && url.port().is_none()
                    && url.path().starts_with("/api/"),
                "Invalid Open VSX icon URL"
            );
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .https_only(true)
                .timeout_connect(Some(Duration::from_secs(8)))
                .timeout_global(Some(Duration::from_secs(12)))
                .build()
                .into();
            agent
                .get(url.as_str())
                .call()?
                .body_mut()
                .with_config()
                .limit(MAX_ICON_BYTES as u64)
                .reader()
                .read_to_end(&mut bytes)?;
        }
        ExtensionLogo::Installed { root, icon, .. } => {
            let root = root.canonicalize()?;
            let path = root.join(icon).canonicalize()?;
            anyhow::ensure!(
                path.starts_with(&root) && path.is_file(),
                "Invalid extension icon"
            );
            File::open(path)?
                .take(MAX_ICON_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            anyhow::ensure!(
                bytes.len() <= MAX_ICON_BYTES,
                "The extension icon is too large"
            );
        }
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    anyhow::ensure!(
        matches!(
            reader.format(),
            Some(
                image::ImageFormat::Png
                    | image::ImageFormat::Jpeg
                    | image::ImageFormat::Gif
                    | image::ImageFormat::WebP
            )
        ),
        "Unsupported extension icon"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let mut pixels = reader.decode()?.thumbnail(68, 68).into_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}
