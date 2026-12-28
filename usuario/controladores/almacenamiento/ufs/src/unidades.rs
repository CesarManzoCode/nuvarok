//! El controlador que ve el servicio `disco`: las unidades lógicas como discos
//! SCSI, la partición RPMB para órdenes crudas y el ciclo de vida.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::AparatoAcpi;
use controlador::espera;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Cruda, Datos, FalloOrden, IdUnidad, InfoUnidad, Limites,
    Lugar, Novedades, Orden, Que, Reanudacion, Respuesta, RespuestaCruda, Salud, Sentido, Terminada, TipoUnidad, Transporte, estado, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo};
use scsi::unidad::{Accion, Ejecutor, Rarezas, Resultado, Traslado, UnidadScsi};

use crate::anfitrion::{Anfitrion, Modo, Qcom};
use crate::aparato::{self, bandera, be32, descriptor, octeto};
use crate::cola::{Cola, MAX_DATOS, RESPUESTA, Via};
use crate::reg;

/// Unidades lógicas conocidas.
const LUN_APARATO: u8 = 0xd0;
const LUN_RPMB: u8 = 0xc4;
/// Condiciones de START STOP UNIT.
const ACTIVO: u8 = 1;
const DORMIDO: u8 = 2;
const MAX_REGISTRO: usize = 32;

/// El anfitrión con sus listas: lo que hace falta para mandar algo.
struct Motor {
    anf: Anfitrion,
    cola: Cola,
    dma: Dma,
    intel: bool,
    modo: Modo,
    recuperaciones: u64,
    /// El enlace quedó en hibern8 a mano.
    hibernado: bool,
}

impl Motor {
    /// Del reinicio del anfitrión al aparato listo y a toda velocidad.
    fn iniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.hibernado = false;
        self.anf.habilitar()?;
        self.anf.enlazar()?;
        self.cola.arrancar(&self.anf, &self.dma, self.intel)?;
        let mut ultimo = aparato::nop(&self.anf, &mut self.cola);
        for _ in 0..9 {
            if ultimo.is_ok() {
                break;
            }
            ultimo = aparato::nop(&self.anf, &mut self.cola);
        }
        ultimo?;
        aparato::poner_bandera(&self.anf, &mut self.cola, bandera::INICIAR, 0)?;
        let limite = espera::hasta(2_000_000, || {
            aparato::leer_bandera(&self.anf, &mut self.cola, bandera::INICIAR, 0).is_ok_and(|v| !v)
        });
        if !limite {
            return Err(Fallo::plazo("UFS: el aparato no termina de iniciarse (fDeviceInit)"));
        }
        match self.anf.subir() {
            Ok(m) => self.modo = m,
            // Sin cambio de modo el enlace sigue en PWM-G1: lento pero usable.
            Err(f) => diario.avisar(format!("no se pudo subir de velocidad: {}", f)),
        }
        Ok(())
    }

    fn despertar_enlace(&mut self) -> Result<(), Fallo> {
        if self.hibernado {
            self.anf.hibernar(false)?;
            self.hibernado = false;
        }
        Ok(())
    }

    /// Una orden SCSI a una unidad lógica. `datos` se copia según la vía.
    fn scsi(&mut self, lun: u8, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        self.despertar_enlace()?;
        let (via, largo) = match &datos {
            Traslado::Ninguno => (Via::Ninguna, 0),
            Traslado::Leer(b) => (Via::DelAparato, b.len()),
            Traslado::Escribir(b) => (Via::AlAparato, b.len()),
        };
        if largo > MAX_DATOS || cdb.len() > 16 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "UFS: orden demasiado grande"));
        }
        if let Traslado::Escribir(b) = &datos {
            self.cola.datos.copiar_a(0, b);
        }
        let mut p = [0u8; 32];
        p[0] = 0x01;
        p[1] = match via {
            Via::Ninguna => 0,
            Via::DelAparato => 0x40,
            Via::AlAparato => 0x20,
        };
        p[2] = lun;
        p[12..16].copy_from_slice(&(largo as u32).to_be_bytes());
        for (d, o) in p[16..].iter_mut().zip(cdb) {
            *d = *o;
        }
        self.cola.orden.copiar_a(0, &p);
        let ocs = self.cola.enviar(&self.anf, via, largo, plazo_ms)?;
        let mut r = [0u8; 52];
        self.cola.orden.copiar_de(RESPUESTA, &mut r);
        if ocs != 0 || r[0] != 0x21 {
            return Err(FalloOrden::nuevo(ClaseFallo::Enlace, format!("UFS: OCS {:#x}, respuesta {:#04x}", ocs, r[0])));
        }
        if r[6] != 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("UFS: el aparato no aceptó la orden (respuesta {:#04x})", r[6])));
        }
        let residuo = if r[1] & 0x20 != 0 { u32::from_be_bytes([r[12], r[13], r[14], r[15]]).min(largo as u32) } else { 0 };
        let largo_sentido = usize::from(u16::from_be_bytes([r[32], r[33]])).min(18);
        if let Traslado::Leer(b) = datos {
            let n = b.len() - residuo as usize;
            self.cola.datos.copiar_de(0, &mut b[..n]);
        }
        Ok(Resultado { estado: r[7], sentido: r[34..34 + largo_sentido].to_vec(), resto: residuo })
    }

    fn ssu(&mut self, condicion: u8) -> Result<(), FalloOrden> {
        let cdb = [0x1b, 0, 0, 0, condicion << 4, 0];
        let mut r = self.scsi(LUN_APARATO, &cdb, Traslado::Ninguno, 30_000)?;
        // El primer pedido tras reiniciar contesta con la atención pendiente.
        if r.estado != 0 {
            r = self.scsi(LUN_APARATO, &cdb, Traslado::Ninguno, 30_000)?;
        }
        if r.estado != 0 {
            return Err(scsi::unidad::fallo_de("START STOP UNIT", &r));
        }
        Ok(())
    }
}

struct Logica<'a> {
    motor: &'a mut Motor,
    lun: u8,
}

impl Ejecutor for Logica<'_> {
    fn ejecutar(&mut self, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        self.motor.scsi(self.lun, cdb, datos, plazo_ms)
    }
}

struct Unidad {
    id: IdUnidad,
    lun: u8,
    /// La RPMB no es un disco: solo órdenes crudas.
    scsi: Option<UnidadScsi>,
    info: InfoUnidad,
    contadores: Contadores,
    registro: Vec<String>,
}

pub struct Ufs {
    motor: Motor,
    unidades: Vec<Unidad>,
    novedades: Novedades,
    diario: Diario,
    descripcion: String,
    firmware_ahit: u32,
    ida: bool,
    /// Si vino del ACPI: se devuelve después de soltar el anfitrión.
    acpi: Option<Box<dyn AparatoAcpi>>,
}

impl Drop for Ufs {
    /// A un aparato ACPI nadie le corta el bus al soltarlo, como a los de PCI:
    /// se detiene aquí, antes de que su memoria sea de otro.
    fn drop(&mut self) {
        if self.acpi.is_some() {
            self.motor.anf.detener();
        }
    }
}

impl Ufs {
    pub fn nuevo(
        r: Registros,
        dma: Dma,
        intel: bool,
        sin_ahit: bool,
        diario: Diario,
        acpi: Option<Box<dyn AparatoAcpi>>,
    ) -> Result<Ufs, Fallo> {
        let firmware_ahit = r.leer32(reg::AHIT);
        // De los que anuncia el ACPI solo se conocen los de Qualcomm.
        let qcom = match &acpi {
            Some(a) if a.hid().starts_with("QCOM") => Some(Qcom::leer(&r)?),
            _ => None,
        };
        let anf = Anfitrion::nuevo(r, sin_ahit, intel || qcom.is_some(), qcom);
        let cola = Cola::nueva(&dma)?;
        let motor = Motor { anf, cola, dma, intel, modo: Modo::default(), recuperaciones: 0, hibernado: false };
        let mut u = Ufs { motor, unidades: Vec::new(), novedades: Novedades::default(), diario, descripcion: String::new(), firmware_ahit, ida: false, acpi };
        u.motor.iniciar(&mut u.diario)?;
        u.reconocer()?;
        Ok(u)
    }

    fn reconocer(&mut self) -> Result<(), Fallo> {
        let m = &mut self.motor;
        let ap = aparato::leer_descriptor(&m.anf, &mut m.cola, descriptor::APARATO, 0)?;
        let geo = aparato::leer_descriptor(&m.anf, &mut m.cola, descriptor::GEOMETRIA, 0)?;
        let fabricante = aparato::cadena(&m.anf, &mut m.cola, octeto(&ap, 0x14));
        let modelo = aparato::cadena(&m.anf, &mut m.cola, octeto(&ap, 0x15));
        let serie = aparato::cadena(&m.anf, &mut m.cola, octeto(&ap, 0x16));
        let luns: u8 = if octeto(&geo, 0x0c) == 1 { 32 } else { 8 };
        self.descripcion = format!(
            "UFS {:x}.{:x} (anfitrión {:x}.{:x}): {} {}, enlace {}, {}",
            octeto(&ap, 0x10),
            octeto(&ap, 0x11),
            m.anf.version >> 8 & 0xf,
            m.anf.version >> 4 & 0xf,
            fabricante,
            modelo,
            m.modo.texto(),
            if m.cola.con_colas() { "con MCQ" } else { "lista única" }
        );
        self.diario.anotar(self.descripcion.clone());
        // WriteBooster: compartido (índice 0) o de una unidad lógica concreta.
        let con_wb = be32(&ap, 0x4f) & 1 << 8 != 0;
        let compartido = octeto(&ap, 0x54) == 1 && be32(&ap, 0x55) != 0;
        let dedicado_tipo = octeto(&ap, 0x54) == 0;
        let mut wb = (con_wb && compartido).then_some(0u8);
        let mut siguiente: IdUnidad = 1;
        for lun in 0..luns {
            let m = &mut self.motor;
            let Ok(ud) = aparato::leer_descriptor(&m.anf, &mut m.cola, descriptor::UNIDAD, lun) else { continue };
            if octeto(&ud, 3) != 1 {
                continue;
            }
            if con_wb && dedicado_tipo && wb.is_none() && be32(&ud, 0x29) != 0 {
                wb = Some(lun);
            }
            let bloque = 1u32.checked_shl(u32::from(octeto(&ud, 0x0a))).filter(|b| (512..=65536).contains(b)).unwrap_or(4096);
            let mut base = InfoUnidad {
                transporte: Transporte::Ufs,
                lugar: Lugar { puerto: 0, objetivo: 0, unidad: u64::from(lun) },
                fabricante: fabricante.clone(),
                modelo: modelo.clone(),
                serie: serie.clone(),
                velocidad: m.modo.velocidad(),
                cola: 1,
                rotacion: 1,
                limites: Limites {
                    sectores: MAX_DATOS as u32 / bloque,
                    tramos: 1,
                    bytes_tramo: MAX_DATOS as u32,
                    alineacion: 4,
                    frontera: 0,
                    sin_huecos: 0,
                    profundidad: 1,
                },
                sabe: sabe::SALUD,
                ..InfoUnidad::default()
            };
            if octeto(&ud, 5) != 0 {
                base.estado |= estado::SOLO_LECTURA;
            }
            let rarezas = Rarezas { modo10: true, sin_ata: true, maximo_sectores: MAX_DATOS as u32 / bloque, ..Rarezas::default() };
            let mut ej = Logica { motor: &mut self.motor, lun };
            match UnidadScsi::descubrir(&mut ej, base, rarezas, 3_000) {
                Ok(Some(s)) => {
                    let mut info = s.info.clone();
                    info.sabe |= sabe::SALUD;
                    info.notas.push(format!("unidad lógica {}", lun));
                    self.anunciar(siguiente, lun, Some(s), info);
                    siguiente += 1;
                }
                Ok(None) => {}
                Err(f) => self.diario.avisar(format!("unidad lógica {}: {}", lun, f)),
            }
        }
        if let Some(lun) = wb {
            self.acelerar_escritura(lun);
        }
        // La RPMB: el protocolo (SECURITY PROTOCOL 0xEC) lo pone quien la use.
        let mut ej = Logica { motor: &mut self.motor, lun: LUN_RPMB };
        if ej.ejecutar(&scsi::cdb::prueba_lista(), Traslado::Ninguno, 5_000).is_ok() {
            let info = InfoUnidad {
                tipo: TipoUnidad::Otra(0x1e),
                transporte: Transporte::Ufs,
                lugar: Lugar { puerto: 0, objetivo: 0, unidad: u64::from(LUN_RPMB) },
                fabricante,
                modelo: format!("{} RPMB", modelo),
                serie,
                sabe: sabe::CRUDA_SCSI,
                notas: Vec::from([String::from("partición protegida contra repetición")]),
                ..InfoUnidad::default()
            };
            self.anunciar(siguiente, LUN_RPMB, None, info);
        }
        Ok(())
    }

    fn anunciar(&mut self, id: IdUnidad, lun: u8, scsi: Option<UnidadScsi>, info: InfoUnidad) {
        self.novedades.cambios.push(CambioUnidad::Nueva { id, info: Box::new(info.clone()) });
        self.unidades.push(Unidad { id, lun, scsi, info, contadores: Contadores::default(), registro: Vec::new() });
    }

    fn acelerar_escritura(&mut self, indice: u8) {
        let m = &mut self.motor;
        for idn in [bandera::ESCRITURA_RAPIDA, bandera::VOLCAR_EN_HIBERN8] {
            if let Err(f) = aparato::poner_bandera(&m.anf, &mut m.cola, idn, indice) {
                self.diario.avisar(format!("WriteBooster: {}", f));
                return;
            }
        }
        self.diario.anotar("WriteBooster encendido");
    }

    /// Reinicia todo y vuelve a poner lo que se había elegido.
    fn recuperar(&mut self, causa: &str) -> Result<(), Fallo> {
        self.motor.recuperaciones += 1;
        self.diario.avisar(format!("se reinicia el anfitrión: {}", causa));
        self.motor.iniciar(&mut self.diario)?;
        self.motor.ssu(ACTIVO).map_err(|f| Fallo::protocolo(f.texto))
    }

    fn hacer(&mut self, i: usize, que: &Que, datos: &mut Datos, plazo_ms: u32) -> Result<Respuesta, FalloOrden> {
        let u = &self.unidades[i];
        let lun = u.lun;
        if let Que::Salud = que {
            return self.salud().map(|s| Respuesta::Salud(Box::new(s)));
        }
        let Some(s) = &u.scsi else {
            return self.cruda(lun, que, datos, plazo_ms);
        };
        let Some(mut comando) = s.traducir(que)? else { return Ok(Respuesta::Nada) };
        let mut intento = 0;
        loop {
            let mut nada = Vec::new();
            let b: &mut Vec<u8> = if !comando.parametros.is_empty() {
                &mut comando.parametros
            } else {
                match datos {
                    Datos::Bytes(b) => b,
                    _ => &mut nada,
                }
            };
            let largo = b.len() as u32;
            let traslado = match comando.direccion {
                Sentido::Ninguno => Traslado::Ninguno,
                Sentido::DelAparato => Traslado::Leer(b),
                Sentido::AlAparato => Traslado::Escribir(b),
            };
            let plazo = if plazo_ms != 0 { plazo_ms } else { comando.plazo_ms };
            let r = self.motor.scsi(lun, &comando.cdb, traslado, plazo)?;
            let Some(s) = &self.unidades[i].scsi else { return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad cambió")) };
            match s.interpretar(que, &r, largo, intento) {
                Accion::Terminar(t) => return t,
                Accion::Reintentar { tras_ms } => espera::pausa_ms(u64::from(tras_ms)),
                Accion::Arrancar => {
                    self.motor.ssu(ACTIVO)?;
                }
            }
            self.unidades[i].contadores.reintentos += 1;
            intento += 1;
        }
    }

    fn cruda(&mut self, lun: u8, que: &Que, datos: &mut Datos, plazo_ms: u32) -> Result<Respuesta, FalloOrden> {
        let Que::Cruda(Cruda::Scsi { cdb, sentido }) = que else {
            return Err(FalloOrden::no_soportado(que.nombre()));
        };
        let mut nada = Vec::new();
        let b: &mut Vec<u8> = match datos {
            Datos::Bytes(b) => b,
            _ => &mut nada,
        };
        let largo = b.len() as u32;
        let traslado = match sentido {
            Sentido::Ninguno => Traslado::Ninguno,
            Sentido::DelAparato => Traslado::Leer(b),
            Sentido::AlAparato => Traslado::Escribir(b),
        };
        let r = self.motor.scsi(lun, cdb, traslado, plazo_ms.max(10_000))?;
        let movidos = u64::from(largo.saturating_sub(r.resto));
        Ok(Respuesta::Cruda { respuesta: RespuestaCruda::Scsi { estado: r.estado, sentido: r.sentido, resto: r.resto }, movidos })
    }

    /// El descriptor de salud del aparato.
    fn salud(&mut self) -> Result<Salud, FalloOrden> {
        self.motor.despertar_enlace()?;
        let m = &mut self.motor;
        let d = aparato::leer_descriptor(&m.anf, &mut m.cola, descriptor::SALUD, 0)?;
        let (fin, a, b) = (octeto(&d, 2), octeto(&d, 3), octeto(&d, 4));
        let mut s = Salud::default();
        s.bien = (fin != 0).then_some(fin < 3);
        // Cada paso es un 10 % de vida usada; 0x0b es «pasada».
        let peor = a.max(b);
        s.desgaste = (peor != 0).then_some(peor.min(11) * 10);
        match fin {
            2 => s.avisos.push(String::from("queda poca reserva de bloques (80 % usada)")),
            3 => s.avisos.push(String::from("reserva de bloques en estado crítico")),
            _ => {}
        }
        Ok(s)
    }

    fn terminar(&mut self, id: u64, resultado: Result<Respuesta, FalloOrden>, datos: Datos) {
        self.novedades.terminadas.push(Terminada { id, resultado, datos });
    }

    fn retirar_todo(&mut self, motivo: &str) {
        for u in self.unidades.drain(..) {
            self.novedades.cambios.push(CambioUnidad::Retirada { id: u.id, motivo: String::from(motivo) });
        }
    }

    fn vaciar_todo(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.unidades.len() {
            if self.unidades[i].scsi.is_none() {
                continue;
            }
            let lun = self.unidades[i].lun;
            match self.hacer(i, &Que::Vaciar, &mut Datos::Ninguno, 0) {
                Ok(_) => notas.push(format!("unidad lógica {}: caché en el medio", lun)),
                Err(f) => notas.push(format!("unidad lógica {}: no se pudo vaciar: {}", lun, f)),
            }
        }
        notas
    }
}

impl Comun for Ufs {
    fn describir(&self) -> String {
        format!("{}; {} recuperaciones", self.descripcion, self.motor.recuperaciones)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.motor.anf.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = self.vaciar_todo();
        if let Err(f) = self.motor.ssu(DORMIDO) {
            notas.push(format!("el aparato no se durmió: {}", f));
        }
        match self.motor.anf.hibernar(true) {
            Ok(()) => self.motor.hibernado = true,
            Err(f) => notas.push(format!("el enlace no entró en hibern8: {}", f)),
        }
        // A un aparato PCI lo apaga quien lo entregó; a este, nadie más.
        if let Some(a) = &self.acpi {
            self.motor.anf.detener();
            let _ = a.fijar_energia(3);
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if let Some(a) = &self.acpi {
            let _ = a.fijar_energia(0);
        }
        // Al volver de dormir no se sabe qué conservó: se empieza de cero.
        self.motor.iniciar(&mut self.diario)?;
        self.motor.ssu(ACTIVO).map_err(|f| Fallo::protocolo(f.texto))?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::from([format!("enlace {}", self.motor.modo.texto())]) })
    }
}

impl ControladorAlmacenamiento for Ufs {
    fn dma(&self) -> Option<Dma> {
        None
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        let Orden { id, unidad, que, mut datos, plazo_ms } = orden;
        let Some(i) = self.unidades.iter().position(|u| u.id == unidad) else {
            self.terminar(id, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")), datos);
            return Ok(());
        };
        self.unidades[i].contadores.ordenes += 1;
        let mut resultado = self.hacer(i, &que, &mut datos, plazo_ms);
        // Lo que se llevó el transporte se repite una vez tras reiniciar. La
        // RPMB no: repetir una escritura autenticada tiene otro significado.
        if let Err(f) = &resultado
            && matches!(f.clase, ClaseFallo::Plazo | ClaseFallo::Enlace | ClaseFallo::Aparato)
            && f.respuesta.is_none()
            && self.unidades[i].scsi.is_some()
        {
            let causa = format!("{}", f);
            // Primero solo la unidad lógica; si no basta, todo.
            let lun = self.unidades[i].lun;
            let suave = matches!(self.motor.cola.tarea(&self.motor.anf, lun, 0x08), Ok(0x00 | 0x08));
            let mut repetido = suave.then(|| self.hacer(i, &que, &mut datos, plazo_ms));
            if repetido.as_ref().is_none_or(|r| r.is_err()) {
                repetido = match self.recuperar(&causa) {
                    Ok(()) => Some(self.hacer(i, &que, &mut datos, plazo_ms)),
                    Err(f) => {
                        self.diario.avisar(format!("no se recuperó: {}", f));
                        self.unidades[i].info.estado |= estado::CAIDA;
                        let info = Box::new(self.unidades[i].info.clone());
                        self.novedades.cambios.push(CambioUnidad::Cambio { id: unidad, info });
                        None
                    }
                };
            }
            self.unidades[i].contadores.recuperaciones += 1;
            if let Some(r) = repetido {
                resultado = r;
            }
        }
        let u = &mut self.unidades[i];
        match &resultado {
            Ok(_) => match que {
                Que::Leer { sectores, .. } => u.contadores.sectores_leidos += u64::from(sectores),
                Que::Escribir { sectores, .. } => u.contadores.sectores_escritos += u64::from(sectores),
                _ => {}
            },
            Err(f) => {
                u.contadores.errores += 1;
                if u.registro.len() >= MAX_REGISTRO {
                    u.registro.remove(0);
                }
                u.registro.push(format!("{}: {}", que.nombre(), f));
            }
        }
        self.terminar(id, resultado, datos);
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {}

    fn revisar(&mut self) {
        if !self.ida && self.motor.anf.ausente() {
            self.ida = true;
            self.retirar_todo("el anfitrión ya no está");
        }
    }

    fn espera_ms(&self) -> u32 {
        2000
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let u = self.unidades.iter().find(|u| u.id == id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let lun = u.lun;
        self.motor.despertar_enlace()?;
        match self.motor.cola.tarea(&self.motor.anf, lun, 0x08)? {
            0x00 | 0x08 => Ok(()),
            c => Err(Fallo::nuevo(Causa::Rechazado, format!("UFS: el reinicio de la unidad lógica contestó {:#04x}", c))),
        }
    }

    fn ahorrar(&mut self, _id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        // El ahorro es del enlace, común a todas las unidades.
        self.motor.despertar_enlace()?;
        match cuanto {
            Ahorro::ComoEstaba => self.motor.anf.r.escribir32(reg::AHIT, self.firmware_ahit),
            Ahorro::Ninguno => self.motor.anf.hibern8_automatico(0),
            Ahorro::Medio => self.motor.anf.hibern8_automatico(150),
            Ahorro::Maximo => self.motor.anf.hibern8_automatico(10),
            Ahorro::DormirYa => {
                self.vaciar_todo();
                self.motor.anf.hibernar(true)?;
                self.motor.hibernado = true;
            }
        }
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.unidades.iter().find(|u| u.id == id).map(|u| u.contadores.clone()).unwrap_or_default()
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.unidades.iter().find(|u| u.id == id).map(|u| u.registro.clone()).unwrap_or_default()
    }
}
