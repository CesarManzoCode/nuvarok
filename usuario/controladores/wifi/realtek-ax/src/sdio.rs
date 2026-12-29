//! El camino por SDIO (8852AS, 8852BS y 8851BS). Los registros van por una
//! ventana directa o por el acceso indirecto de la tarjeta, según estén el
//! chip encendido o no; las órdenes y las tramas se escriben en la memoria de
//! envío de su canal contando las páginas libres, y lo recibido se lee cuando
//! la tarjeta interrumpe.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::Avisos;
use controlador::buses::sdio::AparatoSdio;
use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};

/// Bloque de las transferencias largas.
const BLOQUE: u16 = 512;
/// Los registros propios de la tarjeta.
const LOCAL: core::ops::Range<u32> = 0x1000..0x1f00;
/// Hasta aquí los registros del chip se alcanzan directamente.
const DIRECTOS: u32 = 0xffff;
/// Los del motor de control de la primera banda, cuyo reloj puede estar parado.
const CONTROL: u32 = 0xc000;
const RELOJ_DE_CONTROL: u32 = 0xc004;

/// Tercer byte del control del bus: pedir la suspensión (bit 0) y si ya se
/// salió de ella (bit 1).
const BUS_EN_SUSPENSO: u32 = 0x1086;
const INDIRECTO_DIRECCION: u32 = 0x1040;
const INDIRECTO_DATO: u32 = 0x1044;
const INDIRECTO_CONTROL: u32 = 0x1048;
const LISTO: u32 = 1 << 31;
const LEER: u8 = 1 << 3;
const ESCRIBIR: u8 = 1 << 2;
/// Sondeos de un acceso indirecto.
const SONDEOS: usize = 50;

const MASCARA_DE_AVISOS: u32 = 0x1100;
const AVISOS_PENDIENTES: u32 = 0x1104;
const LARGO_RECIBIDO: u32 = 0x1108;
/// Las páginas libres y usadas: siete palabras seguidas.
const PAGINAS: u32 = 0x1110;
const HAY_RECIBIDO: u32 = 1 << 0;
/// La máscara de avisos del chip, que aquí no se usa.
const AVISOS_DEL_CHIP: u32 = 0x01a0;

/// Donde se escribe lo que se envía y donde se lee lo recibido.
const ENVIO: u32 = 0x1_0000;
const RECEPCION: u32 = 0x1f00;
const CANAL_ORDENES: usize = 12;
const CANALES: usize = 12;

/// Lo que el chip reserva delante de cada trama en su memoria de paquetes.
const RESERVA: usize = 32 + 24;
/// Bytes de una página de la memoria de paquetes.
const PAGINA: usize = 128;
const DESCRIPTOR_DE_ORDEN: usize = 24;
/// Lecturas de recepción que se hacen como mucho en una vuelta.
const POR_VUELTA: usize = 64;

/// Páginas de cada canal de datos y lo que queda de las comunes.
#[derive(Clone, Copy, Default)]
struct Cupo {
    /// (mínimo, máximo) de cada canal.
    canales: [(u16, u16); CANALES],
    umbral: u16,
    usadas: [u16; CANALES],
    comunes: u16,
    ordenes: u16,
}

impl Cupo {
    /// Aparta lo que gasta una trama, si cabe.
    fn tomar(&mut self, canal: usize, paginas: u16) -> bool {
        let Some(&(minimo, maximo)) = self.canales.get(canal) else { return false };
        let Some(usadas) = self.usadas.get_mut(canal) else { return false };
        if *usadas >= maximo || self.comunes < paginas || (self.comunes <= self.umbral && *usadas > minimo) {
            return false;
        }
        *usadas = usadas.saturating_add(1);
        self.comunes -= paginas;
        true
    }
}

pub struct Sdio {
    aparato: Box<dyn AparatoSdio>,
    avisos: Avisos,
    bloque: u16,
    /// El MAC está encendido: los registros admiten el acceso directo.
    encendido: bool,
    vinculada: bool,
    pub escuchando: bool,
    cupo: Cupo,
    /// Una trama se quedó sin lugar.
    lleno: bool,
    pub errores: u64,
}

fn palabra(b: &[u8], desde: usize) -> u32 {
    let mut v = [0u8; 4];
    if let Some(s) = b.get(desde..desde.saturating_add(4)) {
        v.copy_from_slice(s);
    }
    u32::from_le_bytes(v)
}

impl Sdio {
    pub fn nuevo(aparato: Box<dyn AparatoSdio>, avisos: Avisos) -> Result<Sdio, Fallo> {
        let mut s = Sdio {
            aparato,
            avisos,
            bloque: BLOQUE,
            encendido: false,
            vinculada: false,
            escuchando: false,
            cupo: Cupo::default(),
            lleno: false,
            errores: 0,
        };
        s.tomar()?;
        Ok(s)
    }

    /// Enciende la función de la tarjeta; también al volver de la suspensión,
    /// por si perdió la corriente.
    pub fn tomar(&mut self) -> Result<(), Fallo> {
        self.encendido = false;
        self.lleno = false;
        self.aparato.habilitar(1000).con("encender la función SDIO")?;
        self.bloque = BLOQUE.min(self.aparato.bloque_maximo()).max(8);
        self.aparato.fijar_bloque(self.bloque).con("fijar el bloque SDIO")?;
        self.aparato.mantener_encendida(true).con("mantener la tarjeta con corriente")?;
        self.reanudar_enlace().con("sacar al chip de la suspensión del bus")
    }

    /// El apagado deja al chip con el bus suspendido; antes de tocarlo hay que
    /// sacarlo.
    fn reanudar_enlace(&self) -> Result<(), Fallo> {
        let v = self.aparato.leer8(BUS_EN_SUSPENSO)?;
        self.aparato.escribir8(BUS_EN_SUSPENSO, v & !1)?;
        let mut falla = None;
        let listo = espera::hasta(100_000, || match self.aparato.leer8(BUS_EN_SUSPENSO) {
            Ok(v) => v & 2 != 0,
            Err(f) => {
                falla = Some(f);
                true
            }
        });
        match falla {
            Some(f) => Err(f),
            None if listo => Ok(()),
            None => Err(Fallo::nuevo(Causa::PlazoVencido, "el chip no dice estar listo tras la suspensión")),
        }
    }

    pub fn energia(&mut self, encendido: bool) {
        self.encendido = encendido;
        // Las cuentas de un arranque no valen para el siguiente.
        self.cupo = Cupo::default();
        self.lleno = false;
    }

    pub fn ausente(&self) -> bool {
        self.aparato.ausente()
    }

    fn esperar_listo(&self) -> Result<(), Fallo> {
        for _ in 0..SONDEOS {
            if self.aparato.leer8(INDIRECTO_DIRECCION + 3)? & 0x80 != 0 {
                return Ok(());
            }
        }
        Err(Fallo::nuevo(Causa::PlazoVencido, "el acceso indirecto SDIO no terminó"))
    }

    fn direccion_indirecta(&self, dir: u32) -> Result<(), Fallo> {
        for (i, b) in (0u32..).zip((dir | LISTO).to_le_bytes()) {
            self.aparato.escribir8(INDIRECTO_DIRECCION + i, b)?;
        }
        Ok(())
    }

    fn leer_indirecto(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        let mut v = [0u8; 4];
        if self.encendido {
            let mut o = [0u8; 12];
            o[..4].copy_from_slice(&(dir | LISTO).to_le_bytes());
            o[8] = LEER;
            self.aparato.escribir(INDIRECTO_DIRECCION, &o, false)?;
            let mut b = [0u8; 8];
            let mut bien = false;
            for _ in 0..SONDEOS {
                self.aparato.leer(INDIRECTO_DIRECCION + 3, &mut b, false)?;
                if b[0] & 0x80 != 0 {
                    bien = true;
                    break;
                }
            }
            if !bien {
                return Err(Fallo::nuevo(Causa::PlazoVencido, "el acceso indirecto SDIO no terminó"));
            }
            for (d, s) in v.iter_mut().zip(b.iter().skip(1)).take(ancho) {
                *d = *s;
            }
        } else {
            self.direccion_indirecta(dir)?;
            self.aparato.escribir8(INDIRECTO_CONTROL, LEER)?;
            self.esperar_listo()?;
            for (i, d) in (0u32..).zip(v.iter_mut()).take(ancho) {
                *d = self.aparato.leer8(INDIRECTO_DATO + i)?;
            }
        }
        Ok(u32::from_le_bytes(v))
    }

    fn escribir_indirecto(&self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        let medida = match ancho {
            1 => 0,
            2 => 1,
            _ => 2,
        };
        let v = valor.to_le_bytes();
        if self.encendido {
            let mut o = [0u8; 12];
            o[..4].copy_from_slice(&(dir | LISTO).to_le_bytes());
            o[4..8].copy_from_slice(&v);
            o[8] = ESCRIBIR | medida;
            self.aparato.escribir(INDIRECTO_DIRECCION, &o, false)?;
        } else {
            self.direccion_indirecta(dir)?;
            for (i, b) in (0u32..).zip(v).take(ancho) {
                self.aparato.escribir8(INDIRECTO_DATO + i, b)?;
            }
            self.aparato.escribir8(INDIRECTO_CONTROL, ESCRIBIR | medida)?;
        }
        self.esperar_listo()
    }

    fn leer_seguido(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        let mut v = [0u8; 4];
        let destino = v.get_mut(..ancho).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ancho de registro imposible"))?;
        self.aparato.leer(dir, destino, false)?;
        Ok(u32::from_le_bytes(v))
    }

    fn por_bytes(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        let mut v = [0u8; 4];
        for (i, d) in (0u32..).zip(v.iter_mut()).take(ancho) {
            *d = self.leer(dir.wrapping_add(i), 1)? as u8;
        }
        Ok(u32::from_le_bytes(v))
    }

    pub fn leer(&self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        if ancho > 1 && dir % ancho as u32 != 0 {
            return self.por_bytes(dir, ancho);
        }
        if LOCAL.contains(&dir) {
            if self.encendido && ancho == 4 {
                return self.leer_seguido(dir, 4);
            }
            let mut v = [0u8; 4];
            for (i, d) in (0u32..).zip(v.iter_mut()).take(ancho) {
                *d = self.aparato.leer8(dir + i)?;
            }
            return Ok(u32::from_le_bytes(v));
        }
        if !self.encendido {
            return self.leer_indirecto(dir, ancho);
        }
        if dir > DIRECTOS {
            return self.leer_indirecto(dir, ancho);
        }
        if dir < CONTROL {
            return self.leer_seguido(dir, ancho);
        }
        // Con su reloj parado el motor de control contesta `0xdeadbeef`.
        let base = dir & !3;
        let mut v = self.leer_seguido(base, 4)?;
        for _ in 0..10 {
            if v != 0xdead_beef {
                break;
            }
            self.escribir_indirecto(RELOJ_DE_CONTROL, 4, u32::MAX)?;
            v = self.leer_seguido(base, 4)?;
        }
        let v = v >> (8 * (dir & 3));
        Ok(if ancho >= 4 { v } else { v & ((1u32 << (8 * ancho)) - 1) })
    }

    pub fn escribir(&self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        if ancho > 1 && dir % ancho as u32 != 0 {
            for (i, b) in (0u32..).zip(valor.to_le_bytes()).take(ancho) {
                self.escribir(dir.wrapping_add(i), 1, u32::from(b))?;
            }
            return Ok(());
        }
        let v = valor.to_le_bytes();
        if LOCAL.contains(&dir) {
            if self.encendido && ancho == 4 {
                return self.aparato.escribir(dir, &v, false);
            }
            for (i, b) in (0u32..).zip(v).take(ancho) {
                self.aparato.escribir8(dir + i, b)?;
            }
            return Ok(());
        }
        // Los bytes sueltos del chip van siempre por el acceso indirecto.
        if self.encendido && ancho > 1 && dir <= DIRECTOS {
            let origen = v.get(..ancho).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ancho de registro imposible"))?;
            return self.aparato.escribir(dir, origen, false);
        }
        self.escribir_indirecto(dir, ancho, valor)
    }

    /// El reparto de páginas que se acaba de dar al chip.
    pub fn repartir(&mut self, canales: &[(u16, u16, u8); CANALES], umbral: u16) {
        self.cupo = Cupo { umbral, ..Cupo::default() };
        for (d, &(minimo, maximo, _)) in self.cupo.canales.iter_mut().zip(canales) {
            *d = (minimo, maximo);
        }
    }

    /// Lo que el chip dice que hay libre.
    fn contar(&mut self) -> Result<(), Fallo> {
        let mut b = [0u8; 28];
        self.aparato.leer(PAGINAS, &mut b, false).con("leer las páginas libres")?;
        let de = |v: u32| (v & 0x1fff) as u16;
        let w = palabra(&b, 0);
        self.cupo.comunes = de(w);
        self.cupo.ordenes = de(w >> 16);
        for (i, par) in self.cupo.usadas.chunks_mut(2).enumerate() {
            let w = palabra(&b, 4 + 4 * i);
            for (j, u) in par.iter_mut().enumerate() {
                *u = de(w >> (16 * j));
            }
        }
        Ok(())
    }

    /// Escribe en la memoria de envío del canal: la dirección lleva el largo en
    /// grupos de ocho bytes.
    fn escribir_canal(&mut self, canal: usize, mut paquete: Vec<u8>) -> Result<(), Fallo> {
        let ochos = paquete.len().div_ceil(8);
        if ochos == 0 || ochos > 0x0fff {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no se pueden enviar {} bytes por SDIO", paquete.len())));
        }
        let largo = ochos * 8;
        let bloque = usize::from(self.bloque);
        let total = if largo > bloque { largo.next_multiple_of(bloque) } else { largo };
        paquete.resize(total, 0);
        let direccion = ENVIO | (canal as u32) << 12 | ochos as u32;
        self.aparato.escribir(direccion, &paquete, false).map_err(|f| {
            self.errores = self.errores.saturating_add(1);
            f.en("escribir en la memoria de envío")
        })
    }

    /// Una orden (o un trozo de firmware) ya con su descriptor delante.
    pub fn mandar(&mut self, paquete: Vec<u8>) -> Result<(), Fallo> {
        let largo = paquete.len().saturating_sub(DESCRIPTOR_DE_ORDEN);
        let paginas = (largo.div_ceil(PAGINA) << 1).min(usize::from(u16::MAX)) as u16;
        if self.cupo.ordenes < paginas {
            let mut falla = None;
            let hay = espera::hasta(200_000, || match self.contar() {
                Ok(()) => self.cupo.ordenes >= paginas,
                Err(f) => {
                    falla = Some(f);
                    true
                }
            });
            if let Some(f) = falla {
                return Err(f);
            }
            if !hay {
                return Err(Fallo::nuevo(
                    Causa::PlazoVencido,
                    format!("la cola de órdenes no libera {} páginas (hay {})", paginas, self.cupo.ordenes),
                ));
            }
        }
        self.cupo.ordenes -= paginas;
        self.escribir_canal(CANAL_ORDENES, paquete)
    }

    /// Una trama con su descriptor delante. `extra` es lo que el chip le añade.
    /// `Causa::Lleno` si tras unos milisegundos no hay páginas.
    pub fn enviar(&mut self, canal: usize, paquete: Vec<u8>, largo: usize, extra: usize) -> Result<(), Fallo> {
        let bytes = largo.saturating_add(extra).saturating_add(RESERVA);
        let paginas = (bytes.div_ceil(PAGINA) << 1).min(usize::from(u16::MAX)) as u16;
        if !self.cupo.tomar(canal, paginas) {
            let mut falla = None;
            let hay = espera::hasta(5_000, || match self.contar() {
                Ok(()) => self.cupo.tomar(canal, paginas),
                Err(f) => {
                    falla = Some(f);
                    true
                }
            });
            if let Some(f) = falla {
                return Err(f);
            }
            if !hay {
                self.lleno = true;
                return Err(Fallo::nuevo(Causa::Lleno, "el canal no tiene páginas libres"));
            }
        }
        self.escribir_canal(canal, paquete)
    }

    /// Si una trama se quedó sin lugar y ya lo hay.
    pub fn recupero_lugar(&mut self) -> bool {
        if !self.lleno || self.contar().is_err() || self.cupo.comunes <= self.cupo.umbral {
            return false;
        }
        self.lleno = false;
        true
    }

    /// Espera hasta 200 ms a que el chip suelte todo lo enviado.
    pub fn vaciar(&mut self) -> Result<(), Fallo> {
        let mut falla = None;
        espera::hasta(200_000, || match self.contar() {
            Ok(()) => self.cupo.usadas.iter().all(|&u| u == 0),
            Err(f) => {
                falla = Some(f);
                true
            }
        });
        falla.map_or(Ok(()), Err)
    }

    pub fn escuchar(&mut self) -> Result<(), Fallo> {
        if !self.vinculada {
            self.aparato.vincular_interrupcion(&self.avisos, crate::transporte::AVISO_RECEPCION).con("vincular la interrupción")?;
            self.vinculada = true;
        }
        self.escuchando = true;
        self.escribir(AVISOS_DEL_CHIP, 4, 0)?;
        self.escribir(MASCARA_DE_AVISOS, 4, HAY_RECIBIDO)?;
        self.aparato.confirmar_interrupcion()
    }

    pub fn callar(&mut self) {
        self.escuchando = false;
        if self.escribir(MASCARA_DE_AVISOS, 4, 0).is_err() {
            self.errores = self.errores.saturating_add(1);
        }
    }

    /// Todo lo que la tarjeta tenga para entregar.
    pub fn recibir(&mut self, bloques: &mut Vec<Vec<u8>>) -> Result<(), Fallo> {
        // Lo que avisa se lee y se borra; solo interesa lo recibido.
        let estado = self.leer(AVISOS_PENDIENTES, 4).con("leer los avisos de la tarjeta")?;
        if estado == u32::MAX {
            return Err(Fallo::nuevo(Causa::Ausente, "la tarjeta no contesta"));
        }
        for _ in 0..POR_VUELTA {
            let largo = (self.leer(LARGO_RECIBIDO, 4).con("leer el largo de lo recibido")? & 0x3_ffff) as usize;
            if largo == 0 {
                break;
            }
            let pedido = largo.next_multiple_of(4);
            let bloque = usize::from(self.bloque);
            let pedido = if pedido > bloque { pedido.next_multiple_of(bloque) } else { pedido };
            let mut datos = alloc::vec![0u8; pedido];
            if let Err(f) = self.aparato.leer(RECEPCION, &mut datos, false) {
                self.errores = self.errores.saturating_add(1);
                return Err(f.en("leer lo recibido"));
            }
            datos.truncate(largo);
            bloques.push(datos);
        }
        Ok(())
    }

    /// Atiende la interrupción y la vuelve a armar.
    pub fn atender(&mut self, bloques: &mut Vec<Vec<u8>>) -> Result<(), Fallo> {
        let resultado = self.recibir(bloques);
        self.aparato.confirmar_interrupcion()?;
        resultado
    }
}
