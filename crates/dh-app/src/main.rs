//! Desktop application shell.

slint::slint! {
    #[edition = "1.19"]
    import { VerticalBox } from "std-widgets.slint";

    export component MainWindow inherits Window {
        title: "ef-dahua";
        preferred-width: 960px;
        preferred-height: 600px;
        VerticalBox {
            alignment: center;
            Text {
                text: "No devices yet";
                font-size: 20px;
                horizontal-alignment: center;
            }
            Text {
                text: "Device connections are not implemented in this build.";
                horizontal-alignment: center;
            }
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    MainWindow::new()?.run()
}
