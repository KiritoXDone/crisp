//! Only the explicit drag gesture may expose a file to another application.
use cpui::{Response, Ui};
use crisp_platform::DragOutRequest;
use std::io;

pub(crate) fn file(
    ui: &mut Ui<'_>,
    area: &Response,
    request: impl FnOnce() -> io::Result<DragOutRequest>,
) -> io::Result<()> {
    let mut error = None;
    ui.drag_out(area, || {
        let make = || -> io::Result<cpui::DragOut> {
            let req = request()?;
            req.validate()?;
            #[cfg(target_os = "linux")]
            {
                std::thread::Builder::new()
                    .name("crisp-ui-xdnd".into())
                    .spawn(move || {
                        if let Err(err) = crisp_platform::start_drag_out(&req) {
                            eprintln!("Crisp file drag unavailable: {err:?}");
                        }
                    })?;
                // The platform adapter owns the X11 gesture.
                Ok(cpui::DragOut::default())
            }
            #[cfg(not(target_os = "linux"))]
            Ok(cpui::DragOut::files([req.file_path]))
        };
        make().unwrap_or_else(|e| {
            error = Some(e);
            cpui::DragOut::default()
        })
    });
    error.map_or(Ok(()), Err)
}
