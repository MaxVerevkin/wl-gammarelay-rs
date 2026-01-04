use std::collections::HashMap;
use std::os::fd::{AsRawFd, RawFd};

use anyhow::Result;
use rustbus::{
    DuplexConn, MessageBuilder,
    connection::Timeout,
    get_session_bus_path,
    message_builder::MarshalledMessage,
    params::{Param, Variant},
    wire::unmarshal::traits::Variant as UnVariant,
};
use rustbus_service::{Access, InterfaceImp, MethodContext, PropContext, Service, rustbus};

use crate::color::Color;
use crate::wayland::{ColorMirrorsRoot, WaylandState};

pub struct DbusServer {
    conn: DuplexConn,
    service: Service<WaylandState>,
}

impl AsRawFd for DbusServer {
    fn as_raw_fd(&self) -> RawFd {
        self.conn.as_raw_fd()
    }
}

impl DbusServer {
    pub fn new() -> Result<Option<Self>> {
        let mut conn = rustbus::DuplexConn::connect_to_bus(get_session_bus_path()?, true)?;
        conn.send_hello(Timeout::Infinite)?;

        let mut service = Service::new();

        // See https://github.com/MaxVerevkin/wl-gammarelay-rs/issues/22
        service.set_error_cb("org.freedesktop.DBus.Error.ServiceUnknown", |_| ());

        let req_name_serial =
            conn.send
                .send_message_write_all(&rustbus::standard_messages::request_name(
                    "rs.wl-gammarelay",
                    0,
                ))?;
        let req_name_resp = service.get_reply(&mut conn, req_name_serial, Timeout::Infinite)?;
        if req_name_resp.body.parser().get::<u32>()?
            != rustbus::standard_messages::DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER
        {
            return Ok(None);
        }

        let gammarelay_root_iface = InterfaceImp::new("rs.wl.gammarelay")
            .with_method::<(), ()>("ToggleInverted", toggle_inverted_root_cb)
            .with_method::<UpdateTemperatureArgs, ()>(
                "UpdateTemperature",
                update_temperature_root_cb,
            )
            .with_method::<UpdateGammaArgs, ()>("UpdateGamma", update_gamma_root_cb)
            .with_method::<UpdateBrightnessArgs, ()>("UpdateBrightness", update_brightness_root_cb)
            .with_prop(
                "Inverted",
                Access::ReadWrite(get_inverted_root_cb, set_inverted_root_cb),
            )
            .with_prop(
                "Temperature",
                Access::ReadWrite(get_temperature_root_cb, set_temperature_root_cb),
            )
            .with_prop(
                "Gamma",
                Access::ReadWrite(get_gamma_root_cb, set_gamma_root_cb),
            )
            .with_prop(
                "Brightness",
                Access::ReadWrite(get_brightness_root_cb, set_brightness_root_cb),
            );

        let root = service.root_mut();
        root.add_interface(gammarelay_root_iface);
        root.add_child("outputs", rustbus_service::Object::new());

        Ok(Some(Self { conn, service }))
    }

    pub fn add_output(&mut self, reg_name: u32, name: &str) {
        let reset_color_output_cb = move |ctx: &mut MethodContext<WaylandState>, _args: ()| {
            let default_color = ctx.state.color();
            let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
            output.set_color(default_color);
            output.set_color_mirrors_root(ColorMirrorsRoot::default());

            let color = output.color();
            signal_change(ctx.conn, ctx.object_path, "Inverted", color.inverted.into());
            signal_change(ctx.conn, ctx.object_path, "Temperature", color.temp.into());
            signal_change(ctx.conn, ctx.object_path, "Gamma", color.gamma.into());
            signal_change(
                ctx.conn,
                ctx.object_path,
                "Brightness",
                color.brightness.into(),
            );
        };

        let toggle_inverted_output_cb = move |ctx: &mut MethodContext<WaylandState>, _args: ()| {
            let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
            let color = output.color();
            let inverted = !color.inverted;
            output.set_color(Color { inverted, ..color });
            output.set_color_mirrors_root(ColorMirrorsRoot {
                inverted: false,
                ..output.color_mirrors_root()
            });

            let value = inverted.into();
            signal_change(ctx.conn, ctx.object_path, "Inverted", value);
        };

        let get_inverted_output_cb = move |ctx: PropContext<WaylandState>| {
            ctx.state
                .output_by_reg_name(reg_name)
                .unwrap()
                .color()
                .inverted
        };

        let set_inverted_output_cb = move |ctx: PropContext<WaylandState>, val: UnVariant| {
            let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
            let color = output.color();
            let inverted = val.get::<bool>().unwrap();

            if color.inverted != inverted {
                output.set_color(Color { inverted, ..color });
                output.set_color_mirrors_root(ColorMirrorsRoot {
                    inverted: false,
                    ..output.color_mirrors_root()
                });

                let value = inverted.into();
                signal_change(ctx.conn, ctx.object_path, "Inverted", value);
            }
        };

        let update_brightness_output_cb =
            move |ctx: &mut MethodContext<WaylandState>, args: UpdateBrightnessArgs| {
                let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
                let color = output.color();
                let brightness = (color.brightness + args.delta).clamp(0.0, 1.0);

                if color.brightness != brightness {
                    output.set_color(Color {
                        brightness,
                        ..color
                    });
                    output.set_color_mirrors_root(ColorMirrorsRoot {
                        brightness: false,
                        ..output.color_mirrors_root()
                    });

                    let value = brightness.into();
                    signal_change(ctx.conn, ctx.object_path, "Brightness", value);
                }
            };

        let get_brightness_output_cb = move |ctx: PropContext<WaylandState>| {
            ctx.state
                .output_by_reg_name(reg_name)
                .unwrap()
                .color()
                .brightness
        };

        let set_brightness_output_cb = move |ctx: PropContext<WaylandState>, val: UnVariant| {
            let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
            let color = output.color();
            let brightness = val.get::<f64>().unwrap().clamp(0.0, 1.0);

            if color.brightness != brightness {
                output.set_color(Color {
                    brightness,
                    ..color
                });
                output.set_color_mirrors_root(ColorMirrorsRoot {
                    brightness: false,
                    ..output.color_mirrors_root()
                });

                let value = brightness.into();
                signal_change(ctx.conn, ctx.object_path, "Brightness", value);
            }
        };

        let update_temperature_output_cb =
            move |ctx: &mut MethodContext<WaylandState>, args: UpdateTemperatureArgs| {
                let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
                if let Some(new_color) = output.color().with_updated_temp(args.delta) {
                    output.set_color(new_color);
                    output.set_color_mirrors_root(ColorMirrorsRoot {
                        temp: false,
                        ..output.color_mirrors_root()
                    });

                    let value = new_color.temp.into();
                    signal_change(ctx.conn, ctx.object_path, "Temperature", value);
                }
            };

        let get_temperature_output_cb = move |ctx: PropContext<WaylandState>| {
            ctx.state.output_by_reg_name(reg_name).unwrap().color().temp
        };

        let set_temperature_output_cb = move |ctx: PropContext<WaylandState>, val: UnVariant| {
            let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
            let color = output.color();
            let temp = val.get::<u16>().unwrap().clamp(1_000, 10_000);

            if color.temp != temp {
                output.set_color(Color { temp, ..color });
                output.set_color_mirrors_root(ColorMirrorsRoot {
                    temp: false,
                    ..output.color_mirrors_root()
                });

                let value = temp.into();
                signal_change(ctx.conn, ctx.object_path, "Temperature", value);
            }
        };

        let update_gamma_output_cb =
            move |ctx: &mut MethodContext<WaylandState>, args: UpdateGammaArgs| {
                let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
                let color = output.color();
                let gamma = (color.gamma + args.delta).max(0.1);

                if color.gamma != gamma {
                    output.set_color(Color { gamma, ..color });
                    output.set_color_mirrors_root(ColorMirrorsRoot {
                        gamma: false,
                        ..output.color_mirrors_root()
                    });

                    let value = gamma.into();
                    signal_change(ctx.conn, ctx.object_path, "Gamma", value);
                }
            };

        let get_gamma_output_cb = move |ctx: PropContext<WaylandState>| {
            ctx.state
                .output_by_reg_name(reg_name)
                .unwrap()
                .color()
                .gamma
        };

        let set_gamma_output_cb = move |ctx: PropContext<WaylandState>, val: UnVariant| {
            let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
            let color = output.color();
            let gamma = val.get::<f64>().unwrap().max(0.1);

            if color.gamma != gamma {
                output.set_color(Color { gamma, ..color });
                output.set_color_mirrors_root(ColorMirrorsRoot {
                    gamma: false,
                    ..output.color_mirrors_root()
                });

                let value = gamma.into();
                signal_change(ctx.conn, ctx.object_path, "Gamma", value);
            }
        };

        macro_rules! get_field_mirrors_root_output_cb {
            ($field:ident) => {
                move |ctx: PropContext<WaylandState>| {
                    ctx.state
                        .output_by_reg_name(reg_name)
                        .unwrap()
                        .color_mirrors_root()
                        .$field
                }
            };
        }

        macro_rules! set_field_mirrors_root_output_cb {
            ($field:ident, $dbus_prop:literal) => {
                move |ctx: PropContext<WaylandState>, val: UnVariant| {
                    let default_color = ctx.state.color();
                    let output = ctx.state.mut_output_by_reg_name(reg_name).unwrap();
                    let color_mirrors_root = output.color_mirrors_root();
                    let mirrors_root = val.get::<bool>().unwrap();

                    if color_mirrors_root.$field != mirrors_root {
                        if mirrors_root {
                            output.set_color(Color {
                                $field: default_color.$field,
                                ..output.color()
                            })
                        }
                        output.set_color_mirrors_root(ColorMirrorsRoot {
                            $field: mirrors_root,
                            ..color_mirrors_root
                        });

                        let value = mirrors_root.into();
                        signal_change(ctx.conn, ctx.object_path, $dbus_prop, value);
                    }
                }
            };
        }

        let get_inverted_mirrors_root_output_cb = get_field_mirrors_root_output_cb!(inverted);
        let set_inverted_mirrors_root_output_cb =
            set_field_mirrors_root_output_cb!(inverted, "Inverted");

        let get_temperature_mirrors_root_output_cb = get_field_mirrors_root_output_cb!(temp);
        let set_temperature_mirrors_root_output_cb =
            set_field_mirrors_root_output_cb!(temp, "Temperature");

        let get_gamma_mirrors_root_output_cb = get_field_mirrors_root_output_cb!(gamma);
        let set_gamma_mirrors_root_output_cb = set_field_mirrors_root_output_cb!(gamma, "Gamma");

        let get_brightness_mirrors_root_output_cb = get_field_mirrors_root_output_cb!(brightness);
        let set_brightness_mirrors_root_output_cb =
            set_field_mirrors_root_output_cb!(brightness, "Brightness");

        let gammarelay_output_iface = InterfaceImp::new("rs.wl.gammarelay")
            .with_method::<(), ()>("ResetColor", reset_color_output_cb)
            .with_method::<(), ()>("ToggleInverted", toggle_inverted_output_cb)
            .with_method::<UpdateTemperatureArgs, ()>(
                "UpdateTemperature",
                update_temperature_output_cb,
            )
            .with_method::<UpdateGammaArgs, ()>("UpdateGamma", update_gamma_output_cb)
            .with_method::<UpdateBrightnessArgs, ()>(
                "UpdateBrightness",
                update_brightness_output_cb,
            )
            .with_prop(
                "Inverted",
                Access::ReadWrite(get_inverted_output_cb, set_inverted_output_cb),
            )
            .with_prop(
                "Temperature",
                Access::ReadWrite(get_temperature_output_cb, set_temperature_output_cb),
            )
            .with_prop(
                "Gamma",
                Access::ReadWrite(get_gamma_output_cb, set_gamma_output_cb),
            )
            .with_prop(
                "Brightness",
                Access::ReadWrite(get_brightness_output_cb, set_brightness_output_cb),
            )
            .with_prop(
                "InvertedMirrorsRoot",
                Access::ReadWrite(
                    get_inverted_mirrors_root_output_cb,
                    set_inverted_mirrors_root_output_cb,
                ),
            )
            .with_prop(
                "TemperatureMirrorsRoot",
                Access::ReadWrite(
                    get_temperature_mirrors_root_output_cb,
                    set_temperature_mirrors_root_output_cb,
                ),
            )
            .with_prop(
                "GammaMirrorsRoot",
                Access::ReadWrite(
                    get_gamma_mirrors_root_output_cb,
                    set_gamma_mirrors_root_output_cb,
                ),
            )
            .with_prop(
                "BrightnessMirrorsRoot",
                Access::ReadWrite(
                    get_brightness_mirrors_root_output_cb,
                    set_brightness_mirrors_root_output_cb,
                ),
            );

        let mut object = rustbus_service::Object::new();
        object.add_interface(gammarelay_output_iface);

        let outputs_object = self
            .service
            .get_object_mut("/outputs")
            .expect("object /outputs not found");
        outputs_object.add_child(name.replace('-', "_"), object);
    }

    pub fn remove_output(&mut self, name: &str) {
        let outputs_object = self
            .service
            .get_object_mut("/outputs")
            .expect("object /outputs not found");

        outputs_object.remove_child(&name.replace('-', "_"));
    }

    pub fn poll(&mut self, state: &mut WaylandState) -> Result<()> {
        self.service.run(&mut self.conn, state, Timeout::Nonblock)?;
        Ok(())
    }
}

fn toggle_inverted_root_cb(ctx: &mut MethodContext<WaylandState>, _args: ()) {
    let inverted = !ctx.state.color().inverted;
    ctx.state.set_inverted(inverted);

    signal_change(ctx.conn, ctx.object_path, "Inverted", inverted.into());
    signal_updated_property_to_outputs(ctx.conn, ctx.state, "Inverted", inverted.into());
}

fn get_inverted_root_cb(ctx: PropContext<WaylandState>) -> bool {
    ctx.state.color().inverted
}

fn set_inverted_root_cb(ctx: PropContext<WaylandState>, val: UnVariant) {
    let val = val.get::<bool>().unwrap();
    if ctx.state.color().inverted != val {
        ctx.state.set_inverted(val);

        signal_change(ctx.conn, ctx.object_path, ctx.name, val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, ctx.name, val.into());
    }
}

#[derive(rustbus_service::Args)]
struct UpdateBrightnessArgs {
    delta: f64,
}

fn update_brightness_root_cb(ctx: &mut MethodContext<WaylandState>, args: UpdateBrightnessArgs) {
    if ctx.state.update_brightness(args.delta) {
        let val = ctx.state.color().brightness;
        signal_change(ctx.conn, ctx.object_path, "Brightness", val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, "Brightness", val.into());
    }
}

fn get_brightness_root_cb(ctx: PropContext<WaylandState>) -> f64 {
    ctx.state.color().brightness
}

fn set_brightness_root_cb(ctx: PropContext<WaylandState>, val: UnVariant) {
    let val = val.get::<f64>().unwrap().clamp(0.0, 1.0);
    if ctx.state.color().brightness != val {
        ctx.state.set_brightness(val);

        signal_change(ctx.conn, ctx.object_path, ctx.name, val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, ctx.name, val.into());
    }
}

#[derive(rustbus_service::Args)]
struct UpdateTemperatureArgs {
    delta: i16,
}

fn update_temperature_root_cb(ctx: &mut MethodContext<WaylandState>, args: UpdateTemperatureArgs) {
    if ctx.state.update_temperature(args.delta) {
        let val = ctx.state.color().temp;
        signal_change(ctx.conn, ctx.object_path, "Temperature", val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, "Temperature", val.into());
    }
}

fn get_temperature_root_cb(ctx: PropContext<WaylandState>) -> u16 {
    ctx.state.color().temp
}

fn set_temperature_root_cb(ctx: PropContext<WaylandState>, val: UnVariant) {
    let val = val.get::<u16>().unwrap().clamp(1_000, 10_000);
    if ctx.state.color().temp != val {
        ctx.state.set_temperature(val);

        signal_change(ctx.conn, ctx.object_path, ctx.name, val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, ctx.name, val.into());
    }
}

#[derive(rustbus_service::Args)]
struct UpdateGammaArgs {
    delta: f64,
}

fn update_gamma_root_cb(ctx: &mut MethodContext<WaylandState>, args: UpdateGammaArgs) {
    if ctx.state.update_gamma(args.delta) {
        let val = ctx.state.color().gamma;
        signal_change(ctx.conn, ctx.object_path, "Gamma", val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, "Gamma", val.into());
    }
}

fn get_gamma_root_cb(ctx: PropContext<WaylandState>) -> f64 {
    ctx.state.color().gamma
}

fn set_gamma_root_cb(ctx: PropContext<WaylandState>, val: UnVariant) {
    let val = val.get::<f64>().unwrap().max(0.1);
    if ctx.state.color().gamma != val {
        ctx.state.set_gamma(val);

        signal_change(ctx.conn, ctx.object_path, ctx.name, val.into());
        signal_updated_property_to_outputs(ctx.conn, ctx.state, ctx.name, val.into());
    }
}

fn prop_changed_message(path: &str, iface: &str, prop: &str, value: Param) -> MarshalledMessage {
    let mut map = HashMap::new();
    map.insert(
        prop,
        Variant {
            sig: value.sig(),
            value,
        },
    );

    let mut sig = MessageBuilder::new()
        .signal("org.freedesktop.DBus.Properties", "PropertiesChanged", path)
        .build();
    sig.body.push_param(iface).unwrap();
    sig.body.push_param(map).unwrap();
    sig.body.push_param::<&[&str]>(&[]).unwrap();
    sig
}

fn signal_change(conn: &mut DuplexConn, path: &str, prop: &str, value: Param) {
    let output_sig = prop_changed_message(path, "rs.wl.gammarelay", prop, value);
    conn.send.send_message_write_all(&output_sig).unwrap();
}

fn signal_updated_property_to_outputs(
    conn: &mut DuplexConn,
    state: &WaylandState,
    name: &str,
    value: Param,
) {
    for output in state.outputs.iter().filter(|output| output.color_changed()) {
        if let Some(path) = output.object_path() {
            signal_change(conn, &path, name, value.clone());
        }
    }
}
