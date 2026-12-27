//! El xHCI como `AnfitrionUsb`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::Fallo;
use controlador::familias::usb::{
    AnfitrionUsb, Capacidades, Conexion, DatosConcentrador, EstadoPuerto, Lpm, NuevoAparato, Pedido, Prueba, PuertoRaiz, PuntoNuevo, Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::pci::Dma;

use super::regs::{self, VUELTA_MFINDEX, trb};
use super::transferencias::{MAX_PAQUETES, MAX_TRANSFERENCIA};
use super::Xhci;
use crate::error::Causa;

impl Comun for Xhci {
    fn describir(&self) -> String {
        let abiertos: usize = self.ranuras.iter().flatten().map(|d| d.eps.iter().flatten().count()).sum();
        let en_vuelo: usize = self.ranuras.iter().flatten().flat_map(|d| d.eps.iter().flatten()).map(|e| e.tds.len()).sum();
        let mut t = format!(
            "xHCI {:x}.{:02x}, {} puertos, {} de {} ranuras, {} endpoints, {} transferencias en vuelo\ninterrupciones por {}{}\nmemoria DMA: {} KiB libres de {}\nUSBSTS {:#010x}, USBCMD {:#010x}, HCCPARAMS1 {:#010x}, HCCPARAMS2 {:#010x}\n",
            self.version >> 8,
            self.version & 0xff,
            self.max_puertos,
            self.ranuras.iter().flatten().count(),
            self.max_ranuras,
            abiertos,
            en_vuelo,
            self.modo_interrupcion,
            if self.segundo.is_some() { ", los isócronos aparte" } else { "" },
            self.pool.libre() / 1024,
            self.pool.largo() / 1024,
            self.leer_op(regs::OP_STS),
            self.leer_op(regs::OP_CMD),
            self.hcc1,
            self.hcc2,
        );
        for causa in &self.rarezas.causas {
            t.push_str("particularidad: ");
            t.push_str(causa);
            t.push('\n');
        }
        t
    }

    /// Vacío: el xHCI corre dentro del servicio y anota en su registro.
    fn diario(&self) -> Vec<String> {
        Vec::new()
    }

    fn ausente(&self) -> bool {
        self.muerto
    }

    /// No lo detiene: si la suspensión se cancela, los aparatos siguen como
    /// estaban; si durmió de verdad, `reanudar` lo ve en sus registros. El
    /// servicio no lo toca hasta entonces.
    fn suspender(&mut self) -> Vec<String> {
        Vec::from([String::from("queda como está hasta reanudar")])
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(self.despertar()?)
    }
}

impl AnfitrionUsb for Xhci {
    fn capacidades(&self) -> Capacidades {
        Capacidades {
            nombre: format!("xHCI {:x}.{:02x}", self.version >> 8, self.version & 0xff),
            version: self.version,
            asigna_direccion: true,
            max_transferencia: MAX_TRANSFERENCIA,
            max_paquetes: MAX_PAQUETES,
            corrientes: self.corrientes_posibles(),
            fijados: true,
            vuelta_trama: VUELTA_MFINDEX,
        }
    }

    fn puertos(&self) -> Vec<PuertoRaiz> {
        self.lista_puertos()
    }

    fn dma(&self) -> &Dma {
        &self.dma
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {
        self.interrupcion_pendiente = true;
        self.juntar();
    }

    fn revisar(&mut self) {
        self.juntar();
    }

    fn tomar(&mut self) -> Option<Suceso> {
        self.sucesos.pop_front()
    }

    fn sin_interrupciones(&self) -> bool {
        self.interrupcion.is_none()
    }

    fn estado_puerto(&mut self, puerto: u8) -> Result<EstadoPuerto, Fallo> {
        Ok(self.estado_de(puerto)?)
    }

    fn borrar_cambios(&mut self, puerto: u8, cambios: u32) -> Result<(), Fallo> {
        Ok(self.borrar_esos_cambios(puerto, cambios)?)
    }

    fn conectar_puerto(&mut self, puerto: u8, asentar: bool) -> Result<Conexion, Fallo> {
        match self.preparar_puerto(puerto, asentar) {
            Ok(v) => Ok(Conexion::Lista(v)),
            Err(e) if matches!(e.causa, Causa::Desconectado) => Ok(Conexion::Vacio),
            Err(e) => Err(e.into()),
        }
    }

    fn energia_puerto(&mut self, puerto: u8, encender: bool) -> Result<(), Fallo> {
        Ok(self.dar_energia(puerto, encender)?)
    }

    fn deshabilitar_puerto(&mut self, puerto: u8) -> Result<(), Fallo> {
        Ok(self.deshabilitar(puerto)?)
    }

    fn suspender_puerto(&mut self, puerto: u8, despertar: bool) -> Result<(), Fallo> {
        Ok(self.dormir_puerto(puerto, despertar)?)
    }

    fn reanudar_puerto(&mut self, puerto: u8) -> Result<(), Fallo> {
        Ok(self.reanudar_enlace(puerto)?)
    }

    fn ahorro_puerto(&mut self, puerto: u8, ranura: u8, lpm: Lpm) -> Result<(), Fallo> {
        Ok(self.ahorro(puerto, ranura, lpm)?)
    }

    fn probar_puerto(&mut self, puerto: u8, prueba: Prueba) -> Result<(), Fallo> {
        Ok(self.probar(puerto, prueba)?)
    }

    fn agregar(&mut self, aparato: &NuevoAparato) -> Result<u8, Fallo> {
        Ok(self.crear(aparato)?)
    }

    fn direccionar(&mut self, ranura: u8, _direccion: u8, solo_abrir: bool) -> Result<(), Fallo> {
        Ok(self.dar_direccion(ranura, solo_abrir)?)
    }

    fn direccion(&self, ranura: u8) -> u8 {
        self.direccion_de(ranura)
    }

    fn fijar_paquete_cero(&mut self, ranura: u8, bytes: u16) -> Result<(), Fallo> {
        Ok(self.paquete_cero(ranura, bytes)?)
    }

    fn fijar_concentrador(&mut self, ranura: u8, datos: &DatosConcentrador) -> Result<(), Fallo> {
        Ok(self.concentrador(ranura, datos)?)
    }

    fn fijar_latencia(&mut self, ranura: u8, us: u16) -> Result<(), Fallo> {
        Ok(self.latencia(ranura, us)?)
    }

    fn reiniciado(&mut self, ranura: u8) -> Result<(), Fallo> {
        Ok(self.tras_reinicio(ranura)?)
    }

    fn quitar(&mut self, ranura: u8) {
        self.soltar_ranura(ranura);
    }

    fn abrir(&mut self, ranura: u8, cerrar: &[u8], abrir: &[PuntoNuevo]) -> Result<(), Fallo> {
        Ok(self.abrir_puntos(ranura, cerrar, abrir)?)
    }

    fn encolar(&mut self, ranura: u8, pedido: &Pedido<'_>) -> Result<(), Fallo> {
        self.encolar_pedido(ranura, pedido)
    }

    fn cancelar(&mut self, ranura: u8, punto: u8) -> Result<Vec<u64>, Fallo> {
        Ok(self.vaciar(ranura, punto)?)
    }

    fn reiniciar_secuencia(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo> {
        Ok(self.secuencia_a_cero(ranura, punto)?)
    }

    fn detener(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo> {
        // Antes de la orden: lo que se encole mientras tanto no toca el timbre.
        self.punto_mut(ranura, punto)?.parado = true;
        Ok(self.parar(ranura, punto, trb::SUSPENDER)?)
    }

    fn continuar(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo> {
        Ok(self.seguir(ranura, punto)?)
    }

    fn abrir_corrientes(&mut self, ranura: u8, puntos: &[u8], cuantas: u16) -> Result<u16, Fallo> {
        Ok(self.poner_corrientes(ranura, puntos, cuantas)?)
    }

    fn trama(&self) -> Result<u32, Fallo> {
        match self.mmio.leer32(self.rt + regs::MFINDEX) {
            u32::MAX => Err(Fallo::ausente("leer la microtrama")),
            v => Ok(v % VUELTA_MFINDEX),
        }
    }

    fn ocupacion(&mut self, puerto: u8) -> Result<u32, Fallo> {
        Ok(self.medir_ocupacion(puerto)?)
    }

    fn recuperar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut notas = Vec::new();
        let perdidas = self.retomar(&mut notas)?;
        Ok(Reanudacion { retomado: true, perdidas, notas })
    }
}
