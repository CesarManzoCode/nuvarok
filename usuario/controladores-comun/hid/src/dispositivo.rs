//! El controlador de un aparato con protocolo propio: junta un `Transporte`
//! con un `Protocolo` y es el `ControladorEntrada` que ve el servicio. El
//! protocolo no sabe por dónde le llegan los informes, así que es el mismo por
//! USB y por Bluetooth.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Ajuste, Cambios, Capacidades, ControladorEntrada, Efecto, InfoAparato, InfoEje, Reanudacion, Salida, Suceso, Vibracion, boton, eje,
};
use controlador::modulo::Diario;
use controlador::Fallo;

use crate::controlador_hid::{Llegada, Transporte};
use crate::interprete::Datos;

/// Lo que dura una vibración pedida sin duración, y lo más que dura una: un
/// programa que muere no deja el motor girando.
const MAX_VIBRACION_MS: u32 = 30_000;
const VIBRACION_SIN_PLAZO_MS: u32 = 5_000;

/// Lo que un aparato sabe decir y hacer. Lo que reciba es dato sin confianza.
pub trait Protocolo: Send {
    /// Deja el aparato mandando. Se repite tras un reinicio o una reanudación.
    /// Los informes de entrada ya están pedidos: las respuestas llegan a
    /// `informe`.
    fn preparar(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo>;
    fn aparatos(&self) -> Vec<InfoAparato>;
    /// Un informe de entrada entero.
    fn informe(&mut self, t: &mut dyn Transporte, bytes: &[u8], ahora: Instante, salida: &mut Salida, cambios: &mut Cambios);
    fn proximo_plazo(&self) -> Option<Instante> {
        None
    }
    fn vencer(&mut self, _t: &mut dyn Transporte, _ahora: Instante, _salida: &mut Salida, _cambios: &mut Cambios) {}
    /// Suelta todo lo que se dio por pulsado.
    fn olvidar(&mut self, salida: &mut Salida);
    /// Líneas propias para el detalle.
    fn detalle(&self) -> String {
        String::new()
    }
    /// Antes de suspender: motores parados y lo que ahorre.
    fn apagar(&mut self, _t: &mut dyn Transporte) {}
    /// Las zonas de color de un aparato (`ControladorEntrada::zonas_de_color`).
    fn zonas_de_color(&self, _aparato: u16) -> Vec<String> {
        Vec::new()
    }
    /// Pone un color. Reponerlo al despertar es del protocolo, en `preparar`.
    fn color(&mut self, _t: &mut dyn Transporte, _aparato: u16, _zona: u8, _color: [u8; 3]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las luces de color de este aparato"))
    }
    fn luces(&mut self, _t: &mut dyn Transporte, _aparato: u16, _luces: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("las luces de este aparato"))
    }
    /// Pone los motores; con todo en 0 los para. La duración la lleva quien llama.
    fn vibrar(&mut self, _t: &mut dyn Transporte, _aparato: u16, _v: &Vibracion) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la vibración en este aparato"))
    }
    fn cargar_efecto(&mut self, _t: &mut dyn Transporte, _aparato: u16, _e: &Efecto, _ranura: Option<u16>) -> Result<u16, Fallo> {
        Err(Fallo::no_soportado("los efectos de fuerza en este aparato"))
    }
    fn reproducir_efecto(&mut self, _t: &mut dyn Transporte, _aparato: u16, _ranura: u16, _veces: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los efectos de fuerza en este aparato"))
    }
    fn borrar_efecto(&mut self, _t: &mut dyn Transporte, _aparato: u16, _ranura: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los efectos de fuerza en este aparato"))
    }
    fn ganancia(&mut self, _t: &mut dyn Transporte, _aparato: u16, _ganancia: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la ganancia de fuerza en este aparato"))
    }
    fn ajustar(&mut self, _t: &mut dyn Transporte, _aparato: u16, _ajuste: Ajuste) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("ese ajuste en este aparato"))
    }
}

pub struct Dispositivo<P: Protocolo> {
    transporte: Box<dyn Transporte>,
    protocolo: P,
    diario: Diario,
    despertar: bool,
    /// Cuándo parar cada vibración en marcha.
    fines: Vec<(u16, Instante)>,
    luces: Vec<(u16, u32)>,
}

impl<P: Protocolo + 'static> Dispositivo<P> {
    /// `mayor` es el informe de entrada más largo que se espera.
    pub fn arrancar(
        mut transporte: Box<dyn Transporte>,
        mut protocolo: P,
        mayor: usize,
        mut diario: Diario,
    ) -> Result<Box<dyn ControladorEntrada>, Fallo> {
        diario.anotar(transporte.describir());
        transporte.empezar(mayor)?;
        protocolo.preparar(&mut *transporte, &mut diario)?;
        for a in protocolo.aparatos() {
            diario.anotar(format!("aparato {}: {} (clase {:#x})", a.id, a.nombre, a.clase));
        }
        Ok(Box::new(Dispositivo { transporte, protocolo, diario, despertar: false, fines: Vec::new(), luces: Vec::new() }))
    }

    fn preparar_otra_vez(&mut self) {
        if let Err(f) = self.protocolo.preparar(&mut *self.transporte, &mut self.diario) {
            self.diario.avisar(format!("no volvió a prepararse: {}", f));
        }
        for (aparato, luces) in self.luces.clone() {
            if let Err(f) = self.protocolo.luces(&mut *self.transporte, aparato, luces) {
                self.diario.avisar(format!("no volvieron las luces: {}", f));
            }
        }
    }

    fn repartir(&mut self, llegada: Llegada, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios { aparatos: false, notas: llegada.notas };
        if llegada.reiniciado {
            self.protocolo.olvidar(salida);
            self.preparar_otra_vez();
        }
        let ahora = Instante::ahora();
        for bytes in &llegada.informes {
            self.protocolo.informe(&mut *self.transporte, bytes, ahora, salida, &mut cambios);
        }
        for nota in &cambios.notas {
            self.diario.anotar(nota.clone());
        }
        cambios
    }
}

impl<P: Protocolo + 'static> Comun for Dispositivo<P> {
    fn describir(&self) -> String {
        format!("{}\n{}", self.transporte.describir(), self.protocolo.detalle())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.transporte.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        self.fines.clear();
        self.protocolo.apagar(&mut *self.transporte);
        self.transporte.suspender(self.despertar)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = self.transporte.reanudar()?;
        let mut nada = Salida::new();
        self.protocolo.olvidar(&mut nada);
        self.preparar_otra_vez();
        Ok(r)
    }
}

impl<P: Protocolo + 'static> ControladorEntrada for Dispositivo<P> {
    fn aparatos(&self) -> Vec<InfoAparato> {
        self.protocolo.aparatos()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let llegada = self.transporte.atender(numero, paquete);
        self.repartir(llegada, salida)
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        let fin = self.fines.iter().map(|f| f.1).min();
        [fin, self.protocolo.proximo_plazo(), self.transporte.proximo_plazo()].into_iter().flatten().min()
    }

    fn vencer(&mut self, ahora: Instante, salida: &mut Salida) -> Cambios {
        let llegada = self.transporte.vencer(ahora);
        let mut cambios = self.repartir(llegada, salida);
        self.protocolo.vencer(&mut *self.transporte, ahora, salida, &mut cambios);
        let vencidas: Vec<u16> = self.fines.iter().filter(|f| f.1 <= ahora).map(|f| f.0).collect();
        self.fines.retain(|f| f.1 > ahora);
        for aparato in vencidas {
            if let Err(f) = self.protocolo.vibrar(&mut *self.transporte, aparato, &Vibracion::default()) {
                cambios.notas.push(format!("no se paró la vibración: {}", f));
            }
        }
        cambios
    }

    fn zonas_de_color(&self, aparato: u16) -> Vec<String> {
        self.protocolo.zonas_de_color(aparato)
    }

    fn fijar_color(&mut self, aparato: u16, zona: u8, color: [u8; 3]) -> Result<(), Fallo> {
        self.protocolo.color(&mut *self.transporte, aparato, zona, color)
    }

    fn fijar_luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        self.protocolo.luces(&mut *self.transporte, aparato, luces)?;
        self.luces.retain(|l| l.0 != aparato);
        self.luces.push((aparato, luces));
        Ok(())
    }

    fn vibrar(&mut self, aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        self.protocolo.vibrar(&mut *self.transporte, aparato, v)?;
        self.fines.retain(|f| f.0 != aparato);
        if v.fuerte != 0 || v.debil != 0 || v.gatillo_izquierdo != 0 || v.gatillo_derecho != 0 {
            let ms = if v.duracion_ms == 0 { VIBRACION_SIN_PLAZO_MS } else { v.duracion_ms.min(MAX_VIBRACION_MS) };
            self.fines.push((aparato, Instante::ahora().mas(Duracion::desde_ms(u64::from(ms)))));
        }
        Ok(())
    }

    fn cargar_efecto(&mut self, aparato: u16, efecto: &Efecto, ranura: Option<u16>) -> Result<u16, Fallo> {
        self.protocolo.cargar_efecto(&mut *self.transporte, aparato, efecto, ranura)
    }

    fn reproducir_efecto(&mut self, aparato: u16, ranura: u16, veces: u8) -> Result<(), Fallo> {
        self.protocolo.reproducir_efecto(&mut *self.transporte, aparato, ranura, veces)
    }

    fn borrar_efecto(&mut self, aparato: u16, ranura: u16) -> Result<(), Fallo> {
        self.protocolo.borrar_efecto(&mut *self.transporte, aparato, ranura)
    }

    fn fijar_ganancia(&mut self, aparato: u16, ganancia: u16) -> Result<(), Fallo> {
        self.protocolo.ganancia(&mut *self.transporte, aparato, ganancia)
    }

    fn ajustar(&mut self, aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        self.protocolo.ajustar(&mut *self.transporte, aparato, ajuste)
    }

    fn permitir_despertar(&mut self, si: bool) -> Result<(), Fallo> {
        self.despertar = si;
        Ok(())
    }
}

/// Lo último que se dijo de un aparato: de cada lectura salen solo los cambios.
#[derive(Default)]
pub struct Previo {
    botones: Vec<u16>,
    ejes: Vec<(u16, i32)>,
}

impl Previo {
    pub fn boton(&mut self, id: u16, codigo: u16, presionado: bool, salida: &mut Salida) {
        let estaba = self.botones.contains(&codigo);
        if presionado == estaba {
            return;
        }
        if presionado {
            self.botones.push(codigo);
        } else {
            self.botones.retain(|c| *c != codigo);
        }
        salida.push((id, Suceso::Boton { codigo, presionado }));
    }

    /// Cada botón según su bit de `palabra`.
    pub fn botones(&mut self, id: u16, palabra: u32, tabla: &[(u32, u16)], salida: &mut Salida) {
        for &(mascara, codigo) in tabla {
            self.boton(id, codigo, palabra & mascara != 0, salida);
        }
    }

    pub fn eje(&mut self, id: u16, eje_: u16, valor: i32, salida: &mut Salida) {
        match self.ejes.iter_mut().find(|e| e.0 == eje_) {
            Some(e) if e.1 == valor => return,
            Some(e) => e.1 = valor,
            None => self.ejes.push((eje_, valor)),
        }
        salida.push((id, Suceso::Eje { eje: eje_, valor }));
    }

    /// La cruz como dos ejes de -1, 0 y 1; hacia abajo y a la derecha, 1.
    pub fn cruz(&mut self, id: u16, arriba: bool, abajo: bool, izquierda: bool, derecha: bool, salida: &mut Salida) {
        self.eje(id, eje::CRUZ_X, i32::from(derecha) - i32::from(izquierda), salida);
        self.eje(id, eje::CRUZ_Y, i32::from(abajo) - i32::from(arriba), salida);
    }

    /// Una cruz de ocho direcciones contadas desde arriba en el sentido del
    /// reloj; desde 8, suelta.
    pub fn sombrero(&mut self, id: u16, valor: u8, salida: &mut Salida) {
        let v = if valor < 8 { valor } else { 8 };
        self.cruz(id, matches!(v, 7 | 0 | 1), matches!(v, 3..=5), matches!(v, 5..=7), matches!(v, 1..=3), salida);
    }

    /// Suelta los botones; los ejes se vuelven a decir con la próxima lectura.
    pub fn soltar(&mut self, id: u16, salida: &mut Salida) {
        for codigo in self.botones.drain(..) {
            salida.push((id, Suceso::Boton { codigo, presionado: false }));
        }
        self.ejes.clear();
    }
}

fn rango(eje_: u16, minimo: i32, maximo: i32, zona_muerta: i32) -> InfoEje {
    InfoEje { eje: eje_, minimo, maximo, zona_muerta, resolucion: 0 }
}

/// Los ejes de un mando corriente: dos palancas de `-tope..=tope`, dos
/// gatillos de `0..=gatillo` y la cruz.
pub fn ejes_de_mando(tope: i32, zona_muerta: i32, gatillo: i32) -> Vec<InfoEje> {
    let mut e: Vec<InfoEje> = [eje::X, eje::Y, eje::RX, eje::RY].iter().map(|&a| rango(a, -tope, tope, zona_muerta)).collect();
    e.push(rango(eje::GATILLO_IZQUIERDO, 0, gatillo, 0));
    e.push(rango(eje::GATILLO_DERECHO, 0, gatillo, 0));
    e.push(rango(eje::CRUZ_X, -1, 1, 0));
    e.push(rango(eje::CRUZ_Y, -1, 1, 0));
    e
}

/// Los seis ejes de movimiento, en cuentas del aparato con signo de 16 bits.
pub fn ejes_de_movimiento() -> Vec<InfoEje> {
    let ejes = [eje::ACEL_X, eje::ACEL_Y, eje::ACEL_Z, eje::GIRO_X, eje::GIRO_Y, eje::GIRO_Z];
    ejes.iter().map(|&a| rango(a, -32768, 32767, 0)).collect()
}

/// Los botones de un mando corriente, por su sitio.
pub const BOTONES_DE_MANDO: [u16; 13] = [
    boton::SUR,
    boton::ESTE,
    boton::OESTE,
    boton::NORTE,
    boton::L1,
    boton::R1,
    boton::L2,
    boton::R2,
    boton::SELECCION,
    boton::INICIO,
    boton::GUIA,
    boton::L3,
    boton::R3,
];

/// Un entero de 16 bits con signo en `b[p..]`; 0 si falta.
pub fn le16(b: &[u8], p: usize) -> i16 {
    b.get(p..p + 2).map_or(0, |v| i16::from_le_bytes([v[0], v[1]]))
}

pub fn byte(b: &[u8], p: usize) -> u8 {
    b.get(p).copied().unwrap_or(0)
}

/// CRC-32 (el de IEEE 802.3) de los trozos seguidos.
pub fn crc32(trozos: &[&[u8]]) -> u32 {
    let mut c = u32::MAX;
    for &b in trozos.iter().flat_map(|t| t.iter()) {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

/// Un `InfoAparato` con lo que se sabe de quién es.
pub fn aparato(datos: &Datos, id: u16, clase: u32, capacidades: Capacidades) -> InfoAparato {
    InfoAparato {
        id,
        clase,
        nombre: datos.nombre.clone(),
        fabricante: datos.fabricante,
        producto: datos.producto,
        version: datos.version,
        conexion: datos.conexion,
        ruta: datos.ruta.clone(),
        capacidades,
    }
}
