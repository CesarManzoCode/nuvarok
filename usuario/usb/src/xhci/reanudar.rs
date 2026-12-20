//! Reanudar un controlador xHCI después de dormir (S3), de restaurar una
//! hibernación (S4) o de que se cancele cualquiera de las dos.
//!
//! El firmware pudo dejar el controlador reiniciado y, aunque no, todo
//! dispositivo USB se reinicia al cortarse la corriente de los puertos. Por eso
//! `reanudar` primero comprueba si el controlador conserva lo que se le
//! programó (`configuracion_perdida`) y:
//!
//! - **Si lo conserva** (por ejemplo, se canceló la suspensión): vuelve a pedir
//!   la interrupción (el aparato pierde su configuración MSI aunque lo demás
//!   siga) y marca los puertos para revisarlos: lo que cambió mientras no se
//!   miraba se atiende como cualquier cambio de puerto.
//! - **Si no lo conserva**: quita todos los aparatos sin hablar con el
//!   controlador (que ya no los conoce; los suscriptores reciben su
//!   desconexión), lo detiene y reinicia (`HCRST`), rehace el DCBAA, los
//!   scratchpads, el anillo de órdenes y el de eventos con la memoria de DMA
//!   que ya tenía fijada, lo programa de nuevo con interrupciones nuevas y lo
//!   arranca; `arrancar` marca los puertos con algo conectado y `servir` los
//!   enumera otra vez, de modo que los suscriptores reciben su conexión y las
//!   clases (HID, RNDIS) se levantan de nuevo.
//!
//! El traspaso de BIOS a sistema operativo no se repite aquí: del xHCI se
//! encarga el núcleo después de restaurar una hibernación
//! (`quitar_controladores_del_firmware`), antes de descongelar.
//!
//! Una transferencia que estaba en vuelo cuando el controlador perdió su
//! configuración no se da por buena: `revisar_estado` ve al controlador
//! detenido sin que se lo pidieran, lo da por perdido (las órdenes y las
//! esperas fallan al instante con `Muerto`) y solo `reanudar` lo devuelve a la
//! vida; al quitar los aparatos, lo que estaba en vuelo se descarta y sus
//! manejadores lo saben por `desconectado`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Puerto;

use super::anillo::{Anillo, AnilloEventos};
use super::regs::{self, cmd, iman, portsc, sts};
use super::{Controlador, TRB_ANILLO_GRANDE};
use crate::error::{ConLugar, R};

/// Lo que pasó al reanudar un controlador.
pub struct Reanudacion {
    /// Hubo que volver a tomarlo (reinicio, anillos y aparatos otra vez).
    pub retomado: bool,
    /// Lo que se comprobó y lo que se hizo.
    pub notas: Vec<String>,
}

impl Controlador {
    /// Lo que el controlador ya no tiene de lo que se le programó. Vacío si lo
    /// conserva todo. Solo lee.
    pub fn configuracion_perdida(&self) -> Vec<String> {
        let mut razones: Vec<String> = Vec::new();
        let estado = self.leer_op(regs::OP_STS);
        if estado == u32::MAX {
            razones.push(String::from("USBSTS lee todo unos (no responde)"));
            return razones;
        }
        if estado & sts::DETENIDO != 0 {
            razones.push(format!("detenido (USBSTS {:#010x})", estado));
        }
        if estado & sts::ERROR_SISTEMA != 0 {
            razones.push(format!("error del sistema (USBSTS {:#010x})", estado));
        }
        if estado & sts::ERROR_CONTROLADOR != 0 {
            razones.push(format!("error del controlador (USBSTS {:#010x})", estado));
        }
        let orden = self.leer_op(regs::OP_CMD);
        if orden & cmd::EJECUTAR == 0 {
            razones.push(format!("USBCMD.R/S apagado (USBCMD {:#010x})", orden));
        }
        let dcbaap = self.mmio.leer64(self.op + regs::OP_DCBAAP) & !0x3f;
        if dcbaap != self.dcbaa.bus {
            razones.push(format!("DCBAAP {:#x} (era {:#x})", dcbaap, self.dcbaa.bus));
        }
        let config = self.leer_op(regs::OP_CONFIG) & 0xff;
        if config != u32::from(self.max_ranuras) {
            razones.push(format!("CONFIG {} (era {})", config, self.max_ranuras));
        }
        let i = self.rt + regs::interruptor(0);
        let erstba = self.mmio.leer64(i + regs::INT_ERSTBA) & !0x3f;
        if erstba != self.eventos.tabla.bus {
            razones.push(format!("ERSTBA {:#x} (era {:#x})", erstba, self.eventos.tabla.bus));
        }
        let erstsz = self.mmio.leer32(i + regs::INT_ERSTSZ) & 0xffff;
        if erstsz != 1 {
            razones.push(format!("ERSTSZ {} (era 1)", erstsz));
        }
        let erdp = self.mmio.leer64(i + regs::INT_ERDP) & !0xf;
        if erdp != self.eventos.deq_bus() {
            razones.push(format!("ERDP {:#x} (era {:#x})", erdp, self.eventos.deq_bus()));
        }
        razones
    }

    /// Lo que se hace con el controlador cuando el sistema vuelve (ver el
    /// comienzo del archivo). Un error es de este controlador: queda dado por
    /// perdido y el detalle completo viaja en el `ErrorUsb`.
    pub fn reanudar(&mut self) -> R<Reanudacion> {
        let mut notas: Vec<String> = Vec::new();
        let mut razones = self.configuracion_perdida();
        if razones.is_empty() && self.muerto {
            razones.push(String::from("estaba dado por perdido"));
        }
        let retomar = !razones.is_empty();
        if let Err(e) = self.aparato.bus_maestro(true) {
            notas.push(format!("AparatoBusMaestro(true) falló: {} ({:?})", e.nombre(), e));
        }
        if retomar {
            notas.push(format!("no conserva su configuración: {}", razones.join("; ")));
            if let Err(e) = self.retomar(&mut notas) {
                self.muerto = true;
                self.en_marcha = false;
                return Err(e.en("volver a tomar el controlador al reanudar"));
            }
        } else {
            notas.push(String::from("conserva su configuración (USBSTS, USBCMD, DCBAAP, CONFIG y el anillo de eventos como se programaron): no se reinicia"));
            self.renovar_interrupcion(&mut notas)?;
            self.marcar_puertos(&mut notas);
        }
        Ok(Reanudacion { retomado: retomar, notas })
    }

    /// Una interrupción nueva (la de antes la perdió el aparato) y, con ella,
    /// el aviso del interruptor 0 y `USBCMD.INTE` como corresponde.
    fn renovar_interrupcion(&mut self, notas: &mut Vec<String>) -> R<()> {
        let puerto = Puerto::desde_manija(self.puerto_servicio.duplicar_igual().en("ObjetoDuplicar (puerto del servicio)")?);
        self.pedir_interrupcion(&puerto, self.indice as u64);
        notas.push(format!("interrupciones por {}", self.modo_interrupcion));
        let con = self.interrupcion.is_some();
        let i = self.rt + regs::interruptor(0);
        self.mmio.escribir32(i + regs::INT_IMAN, iman::PENDIENTE | if con { iman::HABILITADA } else { 0 });
        let orden = self.leer_op(regs::OP_CMD);
        self.escribir_op(regs::OP_CMD, if con { orden | cmd::INTE } else { orden & !cmd::INTE });
        Ok(())
    }

    /// Marca los puertos con algo que atender: conectados, con un cambio de
    /// conexión pendiente o con un aparato que ya no está.
    fn marcar_puertos(&mut self, notas: &mut Vec<String>) {
        let mut marcados = 0;
        for k in 0..self.puertos.len() {
            let numero = self.puertos[k].numero;
            let valor = self.leer_puerto(numero);
            let con_aparato = self.puertos[k].dispositivo.is_some();
            if (valor & (portsc::CONECTADO | portsc::CAMBIO_CONEXION) != 0 || con_aparato) && !self.cambios_puertos.contains(&numero) {
                self.cambios_puertos.push_back(numero);
                marcados += 1;
            }
        }
        notas.push(format!("{} puertos por revisar", marcados));
    }

    /// El controlador ya no sabe nada de lo que se le programó: se quita todo
    /// lo viejo sin hablarle y se arma de nuevo, con la misma memoria de DMA.
    fn retomar(&mut self, notas: &mut Vec<String>) -> R<()> {
        // 1. Lo viejo. Con el controlador dado por perdido, las órdenes y las
        // esperas fallan al instante, así que quitar un aparato no espera 3 s
        // a un controlador que no contesta; sus manejadores reciben
        // `desconectado` y los suscriptores el evento de desconexión.
        self.muerto = true;
        let raices: Vec<u8> = self.puertos.iter().filter_map(|p| p.dispositivo).collect();
        let mut quitados = 0usize;
        for r in raices {
            self.quitar_dispositivo(r, true);
            quitados += 1;
        }
        for r in 1..self.ranuras.len() {
            if self.ranuras[r].is_some() {
                self.quitar_dispositivo(r as u8, true);
                quitados += 1;
            }
        }
        for p in self.puertos.iter_mut() {
            p.dispositivo = None;
        }
        self.cambios_puertos.clear();
        self.completadas.clear();
        self.recuperar.clear();
        self.salida_pendiente_de_controlador();
        self.interrupcion = None;
        self.interrupcion_pendiente = false;
        self.en_marcha = false;
        notas.push(format!("{} aparatos quitados sin hablar con el controlador", quitados));

        // 2. El controlador: detenido y reiniciado.
        self.muerto = false;
        self.reiniciar().map_err(|e| e.en("detener y reiniciar (HCRST)"))?;
        notas.push(String::from("controlador detenido y reiniciado (HCRST)"));

        // 3. Su memoria de DMA, a cero y con los anillos nuevos.
        self.dcbaa.limpiar();
        if let Some((tabla, paginas)) = self.scratch.split_last() {
            for p in paginas {
                p.limpiar();
            }
            self.dcbaa.escribir64(0, tabla.bus);
        }
        let nuevo = Anillo::nuevo(&mut self.pool, TRB_ANILLO_GRANDE).map_err(|e| e.en("anillo de órdenes"))?;
        let viejo = core::mem::replace(&mut self.cmd, nuevo);
        viejo.liberar(&mut self.pool);
        let nuevos = AnilloEventos::nuevo(&mut self.pool, TRB_ANILLO_GRANDE).map_err(|e| e.en("anillo de eventos"))?;
        let viejos = core::mem::replace(&mut self.eventos, nuevos);
        viejos.liberar(&mut self.pool);
        self.cmd_bus = 0;
        self.resultado_cmd = None;
        notas.push(String::from("DCBAA, scratchpads y anillos de órdenes y de eventos vueltos a armar"));

        // 4. Programarlo y arrancarlo; `arrancar` marca los puertos con algo.
        let puerto = Puerto::desde_manija(self.puerto_servicio.duplicar_igual().en("ObjetoDuplicar (puerto del servicio)")?);
        self.programar(&puerto, self.indice as u64)?;
        notas.push(format!("interrupciones por {}", self.modo_interrupcion));
        self.arrancar()?;
        notas.push(format!("controlador en marcha; {} puertos por enumerar", self.cambios_puertos.len()));
        self.generacion += 1;
        Ok(())
    }

    /// Lo que se publicó al quitar los aparatos se queda en `salida` hasta que
    /// el servicio lo reparta; esto solo lo deja anotado en el registro.
    fn salida_pendiente_de_controlador(&self) {
        if !self.salida.is_empty() {
            crate::nota!("{}: {} eventos de desconexión por repartir", self.nombre, self.salida.len());
        }
    }
}
