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
//! - **Si no lo conserva**: suelta todas las ranuras sin hablar con el
//!   controlador, que ya no las conoce, lo detiene y reinicia (`HCRST`), rehace el DCBAA, los
//!   scratchpads, el anillo de órdenes y el de eventos con la memoria de DMA
//!   que ya tenía fijada, lo programa de nuevo con interrupciones nuevas y lo
//!   arranca; `arrancar` avisa de los puertos con algo conectado y el servicio
//!   los enumera otra vez.
//!
//! El traspaso de BIOS a sistema operativo no se repite aquí: del xHCI se
//! encarga el núcleo después de restaurar una hibernación
//! (`quitar_controladores_del_firmware`), antes de descongelar.
//!
//! Una transferencia que estaba en vuelo cuando el controlador perdió su
//! configuración no se da por buena: `revisar_estado` ve al controlador
//! detenido sin que se lo pidieran, lo da por perdido (las órdenes y las
//! esperas fallan al instante con `Muerto`) y solo `reanudar` o `recuperar` lo
//! devuelven a la vida.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::Reanudacion;

use super::anillo::{Anillo, AnilloEventos};
use super::rarezas::Rareza;
use super::regs::{self, cmd, iman, portsc, sts};
use super::{TRB_ANILLO_GRANDE, Xhci, preparar_chip};
use crate::error::R;

impl Xhci {
    /// Lo que el controlador ya no tiene de lo que se le programó. Vacío si lo
    /// conserva todo. Solo lee.
    fn configuracion_perdida(&self) -> Vec<String> {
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
    pub(super) fn despertar(&mut self) -> R<Reanudacion> {
        let mut notas: Vec<String> = Vec::new();
        let mut razones = self.configuracion_perdida();
        if razones.is_empty() && self.muerto {
            razones.push(String::from("estaba dado por perdido"));
        }
        if razones.is_empty() && self.rarezas.tiene(Rareza::PierdeAlDormir) {
            razones.push(String::from("este controlador no conserva su estado aunque lo diga"));
        }
        let retomar = !razones.is_empty();
        let mut perdidas = 0;
        if let Err(e) = self.aparato.bus_maestro(true) {
            notas.push(format!("AparatoBusMaestro(true) falló: {} ({:?})", e.nombre(), e));
        }
        if retomar {
            notas.push(format!("no conserva su configuración: {}", razones.join("; ")));
            perdidas = self.retomar(&mut notas).map_err(|e| e.en("volver a tomar el controlador al reanudar"))?;
        } else {
            notas.push(String::from("conserva su configuración (USBSTS, USBCMD, DCBAAP, CONFIG y el anillo de eventos como se programaron): no se reinicia"));
            self.renovar_interrupcion(&mut notas);
            self.marcar_puertos(&mut notas);
        }
        Ok(Reanudacion { retomado: retomar, perdidas, notas })
    }

    /// Una interrupción nueva (la de antes la perdió el aparato) y, con ella,
    /// el aviso del interruptor 0 y `USBCMD.INTE` como corresponde.
    fn renovar_interrupcion(&mut self, notas: &mut Vec<String>) {
        // La segunda se suelta antes: el modo no cambia mientras quede una viva.
        // Su anillo sigue en su lugar y sin ella se revisa con el otro.
        if let Some(s) = self.segundo.as_mut() {
            s.interrupcion = None;
        }
        self.pedir_interrupcion();
        if self.segundo.is_some() {
            let otra = self.segunda_interrupcion();
            if let Some(s) = self.segundo.as_mut() {
                s.interrupcion = otra;
            }
        }
        notas.push(format!("interrupciones por {}", self.modo_interrupcion));
        let con = self.interrupcion.is_some();
        let i = self.rt + regs::interruptor(0);
        self.mmio.escribir32(i + regs::INT_IMAN, iman::PENDIENTE | if con { iman::HABILITADA } else { 0 });
        let orden = self.leer_op(regs::OP_CMD);
        self.escribir_op(regs::OP_CMD, if con { orden | cmd::INTE } else { orden & !cmd::INTE });
    }

    /// Marca los puertos con algo que atender: conectados, con un cambio de
    /// conexión pendiente o con una ranura en uso.
    fn marcar_puertos(&mut self, notas: &mut Vec<String>) {
        let mut marcados = 0;
        for k in 0..self.puertos.len() {
            let numero = self.puertos[k].numero;
            let valor = self.leer_puerto(numero);
            let con_aparato = self.ranuras.iter().flatten().any(|d| d.puerto_raiz == numero);
            if valor & (portsc::CONECTADO | portsc::CAMBIO_CONEXION) != 0 || con_aparato {
                self.avisar_puerto(numero);
                marcados += 1;
            }
        }
        notas.push(format!("{} puertos por revisar", marcados));
    }

    /// El controlador ya no sabe nada de lo que se le programó: se quita todo
    /// lo viejo sin hablarle y se arma de nuevo, con la misma memoria de DMA.
    /// Devuelve cuántas transferencias se perdieron. Con un fallo queda dado por
    /// perdido.
    pub(super) fn retomar(&mut self, notas: &mut Vec<String>) -> R<usize> {
        let r = self.rearmar(notas);
        if r.is_err() {
            self.muerto = true;
            self.en_marcha = false;
        }
        r
    }

    fn rearmar(&mut self, notas: &mut Vec<String>) -> R<usize> {
        // 1. Lo viejo. Si seguía corriendo, `reiniciar` lo detiene antes de que
        // su memoria se vuelva a usar.
        self.interrupcion = None;
        self.interrupcion_pendiente = false;
        self.en_marcha = false;
        self.muerto = false;
        self.sucesos.clear();
        preparar_chip(&self.nombre, &self.aparato, &self.rarezas, &self.firmware)?;

        // 2. El controlador: detenido y reiniciado.
        self.reiniciar().map_err(|e| e.en("detener y reiniciar (HCRST)"))?;
        notas.push(String::from("controlador detenido y reiniciado (HCRST)"));
        let en_vuelo: usize = self.ranuras.iter().flatten().flat_map(|d| d.eps.iter().flatten()).map(|e| e.tds.len()).sum();
        for r in 1..=self.max_ranuras {
            self.liberar_ranura(r);
        }
        if let Some(s) = self.segundo.take() {
            s.eventos.liberar(&mut self.pool);
        }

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
        self.programar();
        notas.push(format!("interrupciones por {}", self.modo_interrupcion));
        self.arrancar()?;
        notas.push(format!("controlador en marcha; {} puertos por enumerar", self.sucesos.len()));
        Ok(en_vuelo)
    }
}
