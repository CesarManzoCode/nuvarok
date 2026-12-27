//! El puntero absoluto que presta la máquina anfitriona (VirtualBox, VMware): lo
//! ofrece el controlador de buses de ese anfitrión. Declaración:
//! `docs/declaraciones/ctl-entrada-anfitrion.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::anfitrion::CanalAnfitrion;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Cambios, Capacidades, ControladorEntrada, Entrada, InfoAparato, InfoEje, PASOS_RUEDA, Reanudacion, Salida,
    Suceso, Superficie, boton, clase, eje,
};
use controlador::modulo::Diario;
use controlador::remoto::anfitrion::Cliente;
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

const AVISO: u32 = 0;
const ACTIVAR: u32 = 1;
const DESACTIVAR: u32 = 2;
const BOTONES: [(u8, u16); 3] = [(1, boton::IZQUIERDO), (2, boton::DERECHO), (4, boton::MEDIO)];

controlador::modulo! {
    nombre: "ctl-entrada-anfitrion",
    familia: Entrada,
    reglas: &[Regla::otro("anfitrion", "raton-vbox"), Regla::otro("anfitrion", "raton-vmware")],
    firmware: &[],
    iniciar: iniciar,
}

struct Puntero {
    canal: Cliente,
    tipo: String,
    apretados: u8,
    /// Alguna vez dijo botones: entonces son suyos.
    con_botones: bool,
    perdido: bool,
    diario: Diario,
}

impl Comun for Puntero {
    fn describir(&self) -> String {
        format!("puntero absoluto del anfitrión ({})", self.tipo)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.perdido
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.canal.pedir(DESACTIVAR, &[]) {
            Ok(_) => alloc::vec![String::from("puntero del anfitrión apagado")],
            Err(f) => alloc::vec![format!("no se apagó el puntero del anfitrión: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.apretados = 0;
        self.canal.pedir(ACTIVAR, &[])?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorEntrada for Puntero {
    fn aparatos(&self) -> Vec<InfoAparato> {
        let de = |e| InfoEje { eje: e, minimo: 0, maximo: 0xffff, zona_muerta: 0, resolucion: 0 };
        alloc::vec![InfoAparato {
            id: 1,
            clase: clase::RATON,
            nombre: String::from("Puntero del anfitrión"),
            capacidades: Capacidades {
                botones: if self.con_botones { BOTONES.iter().map(|b| b.1).collect() } else { Vec::new() },
                superficie: Some(Superficie { x: de(eje::X), y: de(eje::Y) }),
                ..Capacidades::default()
            },
            ..InfoAparato::default()
        }]
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        for _ in 0..256 {
            let s = match self.canal.recoger() {
                Ok(Some(s)) => s,
                Ok(None) => break,
                Err(f) => {
                    cambios.notas.push(format!("puntero del anfitrión: {}", f));
                    self.perdido = true;
                    break;
                }
            };
            let Some(&[x0, x1, y0, y1, botones, rueda, lateral, valen]) = s.first_chunk::<8>() else { continue };
            let x = i32::from(u16::from_le_bytes([x0, x1]));
            let y = i32::from(u16::from_le_bytes([y0, y1]));
            salida.push((1, Suceso::Posicion { x, y }));
            if valen != 0 {
                if !self.con_botones {
                    self.con_botones = true;
                    cambios.aparatos = true;
                }
                for (bit, codigo) in BOTONES {
                    if (botones ^ self.apretados) & bit != 0 {
                        salida.push((1, Suceso::Boton { codigo, presionado: botones & bit != 0 }));
                    }
                }
                self.apretados = botones;
                if rueda != 0 || lateral != 0 {
                    let pasos = |v: u8| i32::from(v as i8) * PASOS_RUEDA;
                    salida.push((1, Suceso::Rueda { vertical: pasos(rueda), horizontal: pasos(lateral) }));
                }
            }
        }
        cambios
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::protocolo("el servicio del anfitrión no llegó con su canal"));
    };
    let canal = conexion
        .downcast::<biblioteca::Canal>()
        .map_err(|_| Fallo::protocolo("el servicio del anfitrión no llegó con su canal"))?;
    let mut canal = Cliente::nuevo(*canal)?;
    let tipo = canal.tipo();
    canal.vigilar(&avisos, AVISO)?;
    Ok(Box::new(Puntero { canal, tipo, apretados: 0, con_botones: false, perdido: false, diario }))
}
