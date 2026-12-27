//! La puesta en marcha y el apagado del núcleo 802.11, y lo que se le programa
//! en la memoria compartida: modo, direcciones, tasas, colas y ritmo de la red.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Edca, Enlace, Modo, TASAS_LEGADAS, cambio};

use crate::claves::Claves;
use crate::broadcom::Broadcom;
use crate::d11::*;
use crate::dma::{Anillos, COLAS};
use crate::firmware::Formato;
use crate::fisica::FisicaG;
use crate::pio::Pio;
use crate::placa;
use crate::sprom::placa_con;
use crate::trafico::{Pendiente, Transporte};
use crate::trama;

/// Causas de DMA que se piden por cada motor.
const MASCARAS_DMA: [u32; 6] = [0x1_FC00, 0xDC00, 0xDC00, 0x1_DC00, 0xDC00, 0xDC00];
/// Reintentos de las tramas cortas y largas, y cuántos a la primera tasa.
const REINTENTOS_CORTOS: u16 = 7;
const REINTENTOS_LARGOS: u16 = 4;
pub const RESPALDO_CORTO: u16 = 3;
const RESPALDO_LARGO: u16 = 2;
/// Control de la capa física de las tramas que manda solo el microcódigo:
/// CCK, las dos antenas y sin recortar potencia.
const FISICA_POR_OMISION: u16 = 0x00C0 | 0xFC00;
/// Microsegundos antes del TBTT en que avisa el chip.
const PRE_TBTT_US: u16 = 250;

/// El núcleo andando y lo que solo existe mientras anda.
pub struct Marcha {
    pub fisica: FisicaG,
    pub transporte: Transporte,
    pub formato: Formato,
    pub claves: Claves,
    /// Versión, parche, fecha y hora del microcódigo.
    pub version: [u16; 4],
    pub pendientes: Vec<Pendiente>,
    /// Colas que rechazaron una trama por llenas (un bit cada una).
    pub llenas: u8,
    pub cookie: u16,
    /// Las causas de interrupción pedidas ahora.
    pub mascara: u32,
}

impl Broadcom {
    /// Pone el núcleo en marcha desde apagado. Si falla lo deja apagado.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        match self.arrancar_pasos() {
            Ok(()) => Ok(()),
            Err(f) => {
                let estado = self.d.estado();
                self.diario.avisar(format!("no arrancó la radio: {f}; MACCTL, causas y máscara {estado:x?}"));
                self.parar();
                Err(f)
            }
        }
    }

    fn arrancar_pasos(&mut self) -> Result<(), Fallo> {
        let canal = self.canal_deseado();
        let banderas_de_placa = self.sprom.banderas;
        let d = &self.d;
        d.t.cristal(true)?;
        d.t.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
        self.comun.reloj(&d.t, true)?;
        d.reiniciar_nucleo(true)?;
        d.w32(MASCARA_IRQ, 0);
        placa::enrutar_interrupciones(&d.t, &d.chip, d.radio)?;
        // Estos dos cortan las transacciones del bus antes de tiempo.
        if (d.chip.id == 0x4311 && d.chip.rev == 2) || d.chip.id == 0x4312 {
            let v = d.t.de_nucleo(d.radio, placa::SB_IMCFGLO)?;
            d.t.a_nucleo(d.radio, placa::SB_IMCFGLO, (v & !0x77) | 0x3)?;
        }

        let mut fisica = FisicaG::nueva(d, self.placa_g.clone())?;
        fisica.preparar(d)?;

        d.w32(MACCTL, MAC_IHR | MAC_SHM | MAC_MODO_G | MAC_INFRA);
        let version = d.cargar_microcodigo(&self.imagenes.micro, self.imagenes.pcm.as_deref())?;
        let formato = Formato::de(version[0])?;
        d.patillas_al_microcodigo(banderas_de_placa & placa_con::AMPLIFICADOR != 0)?;
        d.valores_iniciales(&self.imagenes.iniciales);
        d.valores_iniciales(&self.imagenes.de_banda);
        d.marcas_del_nucleo(!0, TMS_RELOJ_MAC_FISICA)?;
        d.analogica(true);
        fisica.iniciar(d, canal)?;
        fisica.antena_de_recepcion(d, self.antena);
        d.w32(0x0100, 0x0100_0000);
        if d.rev() < 5 {
            d.w32(0x010C, 0x0100_0000);
        }
        d.ms32(MACCTL, !MAC_INFRA, 0);
        d.ms32(MACCTL, !0, MAC_INFRA);
        self.ajustar_modo();

        let d = &self.d;
        if d.rev() < 3 {
            d.w16(0x060E, 0x0000);
            d.w16(0x0610, 0x8000);
            d.w16(0x0604, 0x0000);
            d.w16(0x0606, 0x0200);
        } else {
            d.w32(0x0188, 0x8000_0000);
            d.w32(0x018C, 0x0200_0000);
        }
        d.w32(MOTIVO_IRQ, 0x0000_4000);
        for (registro, mascara) in MASCARA_DMA.iter().zip(MASCARAS_DMA) {
            d.w32(*registro, mascara);
        }
        d.retardo_de_encendido(self.comun.retardo);

        d.escribir_compartida(shm::REV_NUCLEO, u16::from(d.rev()));
        self.poner_banderas_iniciales(&fisica)?;
        let d = &self.d;
        if d.rev() >= 13 {
            let c = d.capacidad_mac();
            d.escribir_compartida(shm::CAPACIDAD_BAJA, c as u16);
            d.escribir_compartida(shm::CAPACIDAD_ALTA, (c >> 16) as u16);
        }
        d.poner_shm16(SHM_BORRADOR, borrador::REINTENTOS_CORTOS, REINTENTOS_CORTOS);
        d.poner_shm16(SHM_BORRADOR, borrador::REINTENTOS_LARGOS, REINTENTOS_LARGOS);
        d.escribir_compartida(shm::LIMITE_RESPALDO_CORTO, RESPALDO_CORTO);
        d.escribir_compartida(shm::LIMITE_RESPALDO_LARGO, RESPALDO_LARGO);
        // Las respuestas a las sondas las manda el equipo: con 1 µs de plazo el
        // microcódigo nunca llega a mandar las suyas.
        d.escribir_compartida(shm::ESPERA_SONDA, 1);
        memoria_de_tasas(d);
        for donde in [shm::FISICA_BALIZA, shm::FISICA_ACK, shm::FISICA_SONDA] {
            d.escribir_compartida(donde, FISICA_POR_OMISION);
        }
        d.poner_shm16(SHM_BORRADOR, borrador::CW_MINIMA, 0x000F);
        d.poner_shm16(SHM_BORRADOR, borrador::CW_MAXIMA, 0x03FF);
        d.escribir_compartida(shm::TIPO_FISICA, 2);
        d.escribir_compartida(shm::VERSION_FISICA, u16::from(fisica.rev));

        // El reloj lento vuelve a ser del chip salvo que la placa no lo admita.
        self.comun.reloj(&d.t, banderas_de_placa & placa_con::SIN_RELOJ_LENTO != 0)?;
        // Desde acá no puede fallar nada: los motores quedan escribiendo en la
        // memoria del transporte.
        let transporte = if self.usar_pio {
            Transporte::Pio(Pio::nuevas(d)?)
        } else {
            Transporte::Dma(Anillos::nuevos(d, formato.inicio_recepcion())?)
        };
        // El sintetizador necesita más aviso antes de cada baliza en la radio 8.
        let despertar = if fisica.radio_rev == 8 { 2400 } else { 500 };
        d.escribir_compartida(shm::DESPERTAR_SINTETIZADOR, despertar);
        d.direcciones(&self.sprom.mac, &[0; 6]);
        let claves = Claves::nuevas(d);
        self.marcha = Some(Marcha {
            fisica,
            transporte,
            formato,
            claves,
            version,
            pendientes: Vec::new(),
            llenas: 0,
            cookie: 0,
            mascara: irq::PEDIDAS,
        });
        self.diario.anotar(format!(
            "radio en marcha: microcódigo {}.{} (fecha {:#06x}, hora {:#06x}), cola {}",
            version[0],
            version[1],
            version[2],
            version[3],
            if self.usar_pio { "por puertos" } else { "por DMA" }
        ));
        self.aplicar_colas(&Edca::POR_OMISION);

        // Lo que quedara de estados de envío de antes.
        let d = &self.d;
        for _ in 0..512 {
            if d.r32(ESTADO_ENVIO_0) & 1 == 0 {
                break;
            }
            let _ = d.r32(ESTADO_ENVIO_1);
        }
        d.soltar();
        d.w32(MASCARA_IRQ, irq::PEDIDAS);
        Ok(())
    }

    fn poner_banderas_iniciales(&self, fisica: &FisicaG) -> Result<(), Fallo> {
        let d = &self.d;
        let placa = self.sprom.banderas;
        let mut v = d.banderas() | anfitrion::SIM_G;
        if fisica.rev == 1 {
            v |= anfitrion::FILTRO_DC_G;
        }
        if placa & placa_con::AMPLIFICADOR != 0 {
            v |= anfitrion::SUBIR_OFDM;
        }
        if fisica.radio_rev == 6 {
            v |= anfitrion::TSSI_4318;
        }
        if fisica.radio_rev < 6 {
            v |= anfitrion::RECALCULAR_VCO;
        }
        if placa & placa_con::SIN_RELOJ_LENTO != 0 {
            v |= anfitrion::SIN_RELOJ_LENTO;
        }
        // Los puentes PCI viejos pierden el reloj lento.
        if d.chip.sb
            && !d.t.pcie
            && let Some(puente) = d.chip.nucleo(placa::PCI)
            && puente.rev <= 10
        {
            v |= anfitrion::RELOJ_LENTO_PCI;
        }
        // Convivencia con el Bluetooth de la misma placa.
        if placa & placa_con::BLUETOOTH != 0 {
            v |= if placa & placa_con::BLUETOOTH_ALTERNO != 0 { anfitrion::BLUETOOTH_ALT } else { anfitrion::BLUETOOTH };
        }
        v &= !anfitrion::SIN_CFP;
        d.poner_banderas(v);
        Ok(())
    }

    /// Detiene todo y apaga el núcleo y el cristal.
    pub fn parar(&mut self) {
        let marcha = self.marcha.take();
        if self.d.ausente() {
            return;
        }
        let d = &self.d;
        if let Some(mut m) = marcha {
            d.w32(MASCARA_IRQ, 0);
            if let Err(f) = d.detener() {
                self.diario.anotar(format!("al apagar: {f}"));
            }
            if let Err(f) = m.fisica.radio(d, false) {
                self.diario.anotar(format!("al apagar la radio: {f}"));
            }
            d.ms32(MACCTL, !MAC_PSM_CORRE, MAC_PSM_A_CERO);
            if let Err(f) = m.transporte.detener(d) {
                self.diario.avisar(format!("al apagar: {f}"));
            }
        }
        let resultado = d.soltar_patillas().and_then(|()| -> Result<(), Fallo> {
            d.analogica(false);
            d.apagar_nucleo()?;
            d.t.cristal(false)
        });
        if let Err(f) = resultado {
            self.diario.anotar(format!("al apagar el chip: {f}"));
        }
    }

    /// Con el chip apagado, lo enciende lo justo para ver la tecla de radio.
    pub fn mirar_interruptor(&mut self) -> Result<bool, Fallo> {
        let d = &self.d;
        d.t.cristal(true)?;
        d.reiniciar_nucleo(false)?;
        let apagada = d.radio_apagada_por_interruptor();
        d.apagar_nucleo()?;
        d.t.cristal(false)?;
        Ok(apagada)
    }

    // --- Modo y direcciones ---

    /// El modo de la MAC según las interfaces y el filtro puestos.
    pub fn ajustar_modo(&self) {
        let d = &self.d;
        let punto = self.interfaces.iter().any(|i| i.modo == Modo::PuntoAcceso);
        let mut v = d.r32(MACCTL);
        v &= !(MAC_PUNTO
            | MAC_GUARDAR_CONTROL
            | MAC_GUARDAR_PLCP_MAL
            | MAC_GUARDAR_MALAS
            | MAC_PROMISCUA
            | MAC_BALIZAS_AJENAS);
        v |= MAC_INFRA;
        if punto {
            v |= MAC_PUNTO;
        }
        if self.filtro.control {
            v |= MAC_GUARDAR_CONTROL;
        }
        if self.filtro.fcs_mal {
            v |= MAC_GUARDAR_MALAS | MAC_GUARDAR_PLCP_MAL;
        }
        if self.filtro.otras_balizas || self.recorriendo {
            v |= MAC_BALIZAS_AJENAS;
        }
        // Las MAC viejas filtran mal: el equipo descarta lo ajeno.
        if self.filtro.ajenas || d.rev() <= 4 {
            v |= MAC_PROMISCUA;
        }
        d.w32(MACCTL, v);
        let adelanto = match (punto, d.chip.id, d.chip.rev) {
            (true, ..) => 2,
            (false, 0x4306, 3) => 100,
            _ => 50,
        };
        d.adelanto_cfp(adelanto);
        // Las estaciones dormidas las lleva el servicio, no la cola del chip.
        d.ms32(MACCTL, !0, MAC_DESCARTAR_PMQ);
    }

    /// La interfaz que no es de monitor, puesta en el chip.
    pub fn aplicar_interfaz(&mut self) {
        if self.marcha.is_none() {
            return;
        }
        self.ajustar_modo();
        if let Some(i) = self.interfaces.iter().find(|i| i.modo != Modo::Monitor) {
            let bssid = if i.modo == Modo::PuntoAcceso { i.mac } else { [0; 6] };
            self.d.direcciones(&i.mac, &bssid);
            self.d.pre_tbtt(PRE_TBTT_US);
        }
    }

    pub fn aplicar_enlace(&mut self, e: &Enlace, cambios: u32) -> Result<(), Fallo> {
        if self.marcha.is_none() {
            return Ok(());
        }
        let d = &self.d;
        if cambios & cambio::BSSID != 0 {
            d.direcciones(&e.mac, &e.bssid);
        }
        if cambios & cambio::ERP != 0 {
            d.ranura(if e.ranura_corta { 9 } else { 20 });
        }
        if cambios & cambio::TASAS != 0 {
            d.quieta(|| tasas_basicas(d, e.tasas_basicas))?;
        }
        if cambios & cambio::BALIZA != 0 && e.intervalo != 0 {
            d.poner_intervalo(e.intervalo);
        }
        if cambios & cambio::EDCA != 0 {
            self.aplicar_colas(&e.edca);
        }
        Ok(())
    }

    /// Los parámetros de las cuatro colas de acceso (fondo, normal, video, voz).
    pub fn aplicar_colas(&mut self, edca: &[Edca; 4]) {
        let d = &self.d;
        let r = d.quieta(|| {
            for (cola, e) in edca.iter().take(COLAS - 1).enumerate() {
                let base = shm::COLAS_QOS + 32 * cola as u16;
                let ranuras = d.r16(AZAR) & e.cw_min;
                let mut p = [0u16; 16];
                p[0] = e.txop.saturating_mul(32);
                p[1] = e.cw_min;
                p[2] = e.cw_max;
                p[3] = e.cw_min;
                p[4] = u16::from(e.aifsn);
                p[5] = ranuras;
                p[6] = ranuras.saturating_add(u16::from(e.aifsn));
                for (i, v) in p.iter().enumerate() {
                    let donde = base + 2 * i as u16;
                    // La séptima es el estado: se le dice que hay parámetros nuevos.
                    let v = if i == 7 { d.leer_compartida(donde) | 0x0100 } else { *v };
                    d.escribir_compartida(donde, v);
                }
            }
            d.bandera(anfitrion::EDCF, true);
            d.ms16(IFS_CONTROL, !0, IFS_USAR_EDCF);
        });
        if let Err(f) = r {
            self.diario.avisar(format!("no se pudieron poner las colas de acceso: {f}"));
        }
    }
}

/// El microcódigo busca la duración de cada tasa por el código de su PLCP.
fn memoria_de_tasas(d: &D11) {
    for tasa in TASAS_LEGADAS {
        let base: u16 = if trama::es_ofdm(tasa) { 0x0480 } else { 0x04C0 };
        let donde = base + u16::from(trama::codigo(tasa) & 0x0F) * 2;
        let v = d.leer_compartida(donde);
        d.escribir_compartida(donde + 0x20, v);
    }
}

/// Con qué tasa contesta el chip cada tasa, según las básicas de la red: la
/// básica más alta que no la pase.
fn tasas_basicas(d: &D11, basicas: u16) {
    for tasa in TASAS_LEGADAS {
        let mut respuesta = TASAS_LEGADAS[0];
        for (i, b) in TASAS_LEGADAS.iter().enumerate() {
            if basicas & (1 << i) != 0 && *b <= tasa {
                respuesta = *b;
            }
        }
        let (directas, basica) = if trama::es_ofdm(tasa) {
            (shm::OFDM_DIRECTAS, shm::OFDM_BASICAS)
        } else {
            (shm::CCK_DIRECTAS, shm::CCK_BASICAS)
        };
        let puntero = d.leer_compartida(directas + 2 * u16::from(trama::codigo(respuesta) & 0x0F));
        d.escribir_compartida(basica + 2 * u16::from(trama::codigo(tasa) & 0x0F), puntero);
    }
}
