//! La puesta en marcha y la recuperación de excepciones, por pasos: ningún paso
//! espera dentro del hilo de la familia; se avanza con cada interrupción y cada
//! vencimiento. Ficha I-106.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::modulo::Diario;

use crate::chip::{Chip, d2h, h2d};
use crate::dpmaif::Dpmaif;
use crate::{CONTROL_AP, CONTROL_MD, EXCEPCION_CONTROL, Enlace, SALUDO2, contestar_saludo, de_control, pedir_saludo};

const S: i64 = 1_000_000_000;
const PLAZO_SISTEMA: i64 = 20 * S;
const PLAZO_PEDIDO: i64 = 20 * S;
const PLAZO_RESPUESTA: i64 = 10 * S;
/// Cada paso del saludo de excepción.
const PLAZO_EXCEPCION: i64 = 5 * S;
/// Lo que se espera a que el módem termine de contar su excepción.
const PLAZO_REGISTRO: i64 = 45 * S;
/// Cada cuánto se vuelve a mirar mientras hay un paso pendiente.
pub const MIRAR_PASO: i64 = 20_000_000;

/// Los mensajes de control de una excepción.
const EX: u32 = 4;
const EX_ACUSE: u32 = 6;
const EX_FIN: u32 = 8;
const EX_PRUEBA: u32 = 0x4558_4350;
/// Bytes de cada mensaje que se vuelcan como mucho.
const VOLCADO: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fase {
    Quieta,
    Sistema,
    PideMd,
    ContestaMd,
    PideAp,
    ContestaAp,
    ExIniciada,
    ExColas,
    ExTodas,
    ExRegistro,
}

pub enum Paso {
    Sigue,
    /// En marcha; dice si el camino de datos arrancó.
    Arranco(bool),
    /// No arrancó.
    Perdido(Fallo),
    /// La excepción ya se volcó: el módem solo vuelve reiniciándolo.
    Volcado,
}

pub struct Marcha {
    pub fase: Fase,
    hasta: i64,
}

impl Marcha {
    pub fn quieta() -> Marcha {
        Marcha { fase: Fase::Quieta, hasta: 0 }
    }

    pub fn en_curso(&self) -> bool {
        self.fase != Fase::Quieta
    }

    fn pasar(&mut self, fase: Fase, plazo: i64) {
        self.fase = fase;
        self.hasta = monotonico().saturating_add(plazo);
    }

    /// Desde que el sistema del módem arranque: colas, saludo y datos.
    pub fn empezar(&mut self) {
        self.pasar(Fase::Sistema, PLAZO_SISTEMA);
    }

    /// El módem avisó una excepción: se paran las colas y se le contesta.
    pub fn excepcion(&mut self, chip: &Chip, enlace: &mut Enlace, diario: &mut Diario) {
        diario.avisar(format!(
            "excepción del módem: estado {:#010x}, avisos {:#010x}",
            chip.estado_equipo(),
            chip.avisos()
        ));
        chip.acusar(d2h::EXCEPCION);
        if !enlace.md.detener(chip) || !enlace.ap.detener(chip) {
            diario.anotar("una cola CLDMA no se detuvo");
        }
        chip.avisar(h2d::EX_RECIBIDA);
        self.pasar(Fase::ExIniciada, PLAZO_EXCEPCION);
    }

    /// Avanza lo que se pueda sin esperar.
    pub fn avanzar(&mut self, chip: &Chip, enlace: &mut Enlace, dpmaif: &mut Dpmaif, diario: &mut Diario) -> Paso {
        loop {
            let vencido = monotonico() >= self.hasta;
            let falta = |que: &str| Fallo::protocolo(format!("no llegó a tiempo: {}", que));
            match self.fase {
                Fase::Quieta => return Paso::Sigue,
                Fase::Sistema => {
                    if chip.sistema_listo() {
                        chip.preparar_interrupciones();
                        chip.reiniciar_cldma();
                        enlace.secuencias = [0; 4];
                        for c in [&mut enlace.md, &mut enlace.ap] {
                            c.preparar(chip);
                            c.arrancar(chip);
                        }
                        self.pasar(Fase::PideMd, PLAZO_PEDIDO);
                    } else if vencido {
                        return self.perder(falta("que arranque el sistema del módem"));
                    } else {
                        return Paso::Sigue;
                    }
                }
                Fase::PideMd | Fase::PideAp => {
                    let ap = self.fase == Fase::PideAp;
                    let listo = if ap { d2h::SALUDO_AP } else { d2h::SALUDO_MD };
                    if chip.avisos() & listo != 0 {
                        chip.acusar(listo);
                        if let Err(f) = pedir_saludo(chip, enlace, ap) {
                            return self.sin_saludo(ap, f, chip, dpmaif, diario);
                        }
                        self.pasar(if ap { Fase::ContestaAp } else { Fase::ContestaMd }, PLAZO_RESPUESTA);
                    } else if vencido {
                        return self.sin_saludo(ap, falta("que el módem pida el saludo"), chip, dpmaif, diario);
                    } else {
                        return Paso::Sigue;
                    }
                }
                Fase::ContestaMd | Fase::ContestaAp => {
                    let ap = self.fase == Fase::ContestaAp;
                    let canal = if ap { CONTROL_AP } else { CONTROL_MD };
                    let respuesta = enlace.recibir(chip).into_iter().find_map(|(c, d)| {
                        let (id, datos) = de_control(&d)?;
                        (c == canal.entra && id == SALUDO2).then(|| datos.to_vec())
                    });
                    if let Some(datos) = respuesta {
                        if let Err(f) = contestar_saludo(chip, enlace, ap, &datos) {
                            return self.sin_saludo(ap, f, chip, dpmaif, diario);
                        }
                        if ap {
                            return self.datos(chip, dpmaif, diario);
                        }
                        self.pasar(Fase::PideAp, PLAZO_RESPUESTA);
                    } else if vencido {
                        return self.sin_saludo(ap, falta("la respuesta al saludo"), chip, dpmaif, diario);
                    } else {
                        return Paso::Sigue;
                    }
                }
                Fase::ExIniciada | Fase::ExColas | Fase::ExTodas => {
                    let esperado = match self.fase {
                        Fase::ExIniciada => d2h::EX_INICIADA,
                        Fase::ExColas => d2h::EX_COLAS,
                        _ => d2h::EX_TODO,
                    };
                    let llego = chip.avisos() & esperado != 0;
                    if !llego && !vencido {
                        return Paso::Sigue;
                    }
                    if llego {
                        chip.acusar(esperado);
                    } else {
                        diario.anotar(format!("excepción: el aviso {:#x} no llegó; se sigue", esperado));
                    }
                    match self.fase {
                        Fase::ExIniciada => self.pasar(Fase::ExColas, PLAZO_EXCEPCION),
                        Fase::ExColas => {
                            chip.reiniciar_cldma();
                            chip.avisar(h2d::EX_COLAS_LIMPIAS);
                            self.pasar(Fase::ExTodas, PLAZO_EXCEPCION);
                        }
                        _ => {
                            enlace.secuencias = [0; 4];
                            for c in [&mut enlace.md, &mut enlace.ap] {
                                c.preparar(chip);
                                c.arrancar(chip);
                            }
                            self.pasar(Fase::ExRegistro, PLAZO_REGISTRO);
                        }
                    }
                }
                Fase::ExRegistro => {
                    let mut fin = vencido;
                    for (c, d) in enlace.recibir(chip) {
                        diario.avisar(format!("excepción, canal {:#06x}, {} bytes: {}", c, d.len(), hexa(&d)));
                        let ap = c == CONTROL_AP.entra;
                        if !ap && c != CONTROL_MD.entra {
                            continue;
                        }
                        match de_control(&d).map(|m| m.0) {
                            Some(EX) if d.get(4..8) == Some(&EX_PRUEBA.to_le_bytes()) => {
                                if let Err(f) = enlace.mensaje_de_excepcion(chip, ap, EXCEPCION_CONTROL, EX_PRUEBA) {
                                    diario.anotar(f.texto);
                                }
                            }
                            Some(EX_ACUSE) => diario.anotar("el módem recibió la respuesta a su excepción"),
                            Some(EX_FIN) => fin = true,
                            _ => {}
                        }
                    }
                    if !fin {
                        return Paso::Sigue;
                    }
                    self.fase = Fase::Quieta;
                    return Paso::Volcado;
                }
            }
        }
    }

    fn perder(&mut self, f: Fallo) -> Paso {
        self.fase = Fase::Quieta;
        Paso::Perdido(f)
    }

    /// El procesador de aplicaciones solo ofrece diagnóstico: que falte no
    /// estorba.
    fn sin_saludo(&mut self, ap: bool, f: Fallo, chip: &Chip, dpmaif: &mut Dpmaif, diario: &mut Diario) -> Paso {
        if !ap {
            return self.perder(f);
        }
        diario.anotar(format!("sin saludo del procesador de aplicaciones: {}", f));
        self.datos(chip, dpmaif, diario)
    }

    fn datos(&mut self, chip: &Chip, dpmaif: &mut Dpmaif, diario: &mut Diario) -> Paso {
        self.fase = Fase::Quieta;
        match dpmaif.arrancar(chip) {
            Ok(()) => Paso::Arranco(true),
            Err(f) => {
                diario.avisar(format!("el camino de datos no arrancó: {}", f));
                Paso::Arranco(false)
            }
        }
    }
}

fn hexa(d: &[u8]) -> String {
    let mut t: Vec<String> = d.iter().take(VOLCADO).map(|b| format!("{:02x}", b)).collect();
    if d.len() > VOLCADO {
        t.push(String::from("…"));
    }
    t.concat()
}
