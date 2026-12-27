//! La tarjeta entera: la carga y la descarga en su orden, los avisos, el
//! repaso de cada segundo, los ajustes, el sueño y la vuelta de una avería.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_broadcom as comun;
use controlador::familias::red::{
    Capacidades, Contadores, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades, velocidades,
};
use controlador::modulo::Diario;
use controlador::pci::capacidades::id;
use controlador::pci::{Capacidades as Pci, Dma, Registros, Vectores};
use controlador::{Avisos, Fallo, espera};

use biblioteca::interfaz::ModoInterrupcion;

use crate::atenciones::{self, Atenciones, Averia, con_mdio};
use crate::carga::{self, Alcance};
use crate::chip::Chip;
use crate::cola::{Apertura, Cola, MAX_SEGMENTAR};
use crate::contadores::Cuentas;
use crate::enlace::Enlace;
use crate::estado::{self, Bloques, Permiso, Via};
use crate::filtros::{self, DIRECCIONES, Filtros, Modo};
use crate::hsi as h;
use crate::inicio::{self, Inicio, Paginas};
use crate::lenta::{Lenta, Ordenes};
use crate::microcodigo::Microcodigo;
use crate::opticos;
use crate::phy::flujo;
use crate::recuperar;
use crate::regs as r;

pub const MTU_GRANDE: u16 = r::ETH_MAX_JUMBO_PACKET_SIZE as u16;
/// Colas de recepción y envío; en los E1x solo hay cuatro clientes por función.
const COLAS: u32 = 4;
/// Tramas que se entregan de una vez.
const TANDA: usize = 256;
/// Segundos sin avanzar un envío antes de dar la cola por trabada.
const TRABADA: u32 = 5;
/// Segundos entre intentos de volver a levantarla.
const REINTENTO: u32 = 5;
/// Segundos que se espera a que las demás funciones suelten el chip.
const PACIENCIA: u32 = 60;
/// Pulsos que puede atrasarse el firmware de gestión.
const ATRASO: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Marcha {
    Arriba,
    /// Suelta; si no fue a propósito se vuelve a intentar.
    Abajo,
    /// Tras una avería, hasta que se reinicie el chip.
    Averiada,
    /// No se vuelve a tocar hasta que se la quite o se apague el equipo.
    Perdida,
}

/// Lo que hace falta para mandar órdenes, sin tomar la tarjeta entera.
macro_rules! ordenes {
    ($t:ident) => {
        Ordenes { c: &$t.chip, mc: &$t.mc, b: &$t.bloques, lenta: &mut $t.lenta }
    };
}

pub struct Tarjeta {
    pub chip: Chip,
    timbres: Registros,
    dma: Dma,
    avisos: Avisos,
    pub diario: Diario,
    mc: Microcodigo,
    paginas: Paginas,
    bloques: Bloques,
    lenta: Lenta,
    colas: Vec<Cola>,
    /// Cuántas de `colas` se usan, según los vectores que hubo.
    activas: usize,
    filtros: Filtros,
    atenciones: Atenciones,
    enlace: Enlace,
    cuentas: Cuentas,
    vectores: Option<Vectores>,
    via: Via,
    marcha: Marcha,
    /// Esta función lleva el puerto: prepara el PHY y el MAC.
    duena: bool,
    /// Le toca a ella reiniciar el chip.
    lider: bool,
    etiqueta_exterior: bool,
    pub mac: [u8; 6],
    mtu: u16,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    clave: [u8; 40],
    despertar: Despertar,
    despierta: bool,
    pub ultimo: EstadoEnlace,
    pub ausente: bool,
    suspendida: bool,
    /// Alguna orden de parada no se confirmó: el chip puede seguir escribiendo.
    sucia: bool,
    /// Segundos en la marcha actual, si no es `Arriba`.
    espera: u32,
    pulso: u32,
    gestion_muda: bool,
    interrupciones: u64,
    reinicios: u64,
}

impl Tarjeta {
    pub fn nueva(
        mut chip: Chip,
        timbres: Registros,
        dma: Dma,
        avisos: Avisos,
        mut diario: Diario,
        mc: Microcodigo,
    ) -> Result<Tarjeta, Fallo> {
        let bloques = Bloques::leer(&chip)?;
        let etiqueta_exterior = carga::revisar_particion(&chip)?;
        carga::descargar_anterior(&mut chip).map_err(|f| f.en("al descargar el controlador anterior"))?;
        // El reinicio de la función pudo apagarlo.
        chip.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;

        let puerto = chip.leer_puerto();
        let mut mac = puerto.mac;
        if !comun::mac_valida(&mac) {
            mac = comun::mac_al_azar();
            diario.avisar(format!("la tarjeta no trae una MAC válida; usa la {}", comun::texto_mac(&mac)));
        }
        let mut enlace = Enlace::reconocer(&chip, mac)?;
        for nota in enlace.notas.drain(..) {
            diario.anotar(nota);
        }
        let mtu = 1500;
        let quiere = COLAS.min(bloques.cuantos).max(1);
        let mut colas = Vec::new();
        for n in 0..quiere {
            colas.push(Cola::nueva(&chip, &bloques, &dma, n, mtu)?);
        }
        let caps = Pci::de(&chip.aparato);
        let despierta = match caps.buscar(id::ENERGIA)? {
            // Avisa aun sin la alimentación principal (D3 frío).
            Some(en) => caps.leer16(en + 2)? & 0x8000 != 0,
            None => false,
        };
        let mut clave = [0u8; 40];
        for trozo in clave.chunks_mut(4) {
            trozo.copy_from_slice(&comun::mac_al_azar()[2..6]);
        }
        Ok(Tarjeta {
            paginas: Paginas::nuevas(&dma)?,
            lenta: Lenta::nueva(&dma)?,
            activas: colas.len(),
            colas,
            chip,
            timbres,
            dma,
            avisos,
            diario,
            mc,
            bloques,
            filtros: Filtros::default(),
            atenciones: Atenciones::default(),
            enlace,
            cuentas: Cuentas::default(),
            vectores: None,
            via: Via::Linea,
            marcha: Marcha::Abajo,
            duena: false,
            lider: false,
            etiqueta_exterior,
            mac,
            mtu,
            filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
            vlan: None,
            clave,
            despertar: Despertar { magico: despierta && puerto.rasgos & r::PORT_FEATURE_WOL_ENABLED != 0, enlace: false },
            despierta,
            ultimo: EstadoEnlace::default(),
            ausente: false,
            suspendida: false,
            sucia: false,
            espera: 0,
            pulso: 0,
            gestion_muda: false,
            interrupciones: 0,
            reinicios: 0,
        })
    }

    // ---- Carga ----

    /// La toma y la deja moviendo tramas.
    pub fn levantar(&mut self) -> Result<(), Fallo> {
        if self.no_esta() {
            return Err(Fallo::ausente("levantar la tarjeta"));
        }
        // Una avería de antes, de este controlador o de otro, se cura primero.
        if !carga::reinicio_pendiente(&self.chip) {
            let mut notas = Vec::new();
            if let Some(a) = atenciones::paridad(&self.chip, &mut notas) {
                self.avisar_todo(notas);
                carga::marcar_reinicio(&self.chip, a.entera)?;
            }
        }
        for _ in 0..100 {
            if self.paso_reinicio()? {
                return self.cargar();
            }
            espera::pausa_ms(100);
        }
        Err(Fallo::plazo("que se reinicie el chip tras una avería: otra función lo sigue usando"))
    }

    fn cargar(&mut self) -> Result<(), Fallo> {
        let quiere = 1 + self.colas.len() as u32;
        let vectores = Vectores::pedir(&self.chip.aparato, &self.avisos, 0, quiere, 1)?;
        let hay = vectores.cantidad();
        self.via = match vectores.modo() {
            ModoInterrupcion::MsiX if hay > 1 => Via::Varios,
            ModoInterrupcion::MsiX => Via::UnMsix,
            ModoInterrupcion::Msi => Via::Msi,
            ModoInterrupcion::Linea => Via::Linea,
        };
        self.activas = if self.via == Via::Varios { (hay as usize - 1).min(self.colas.len()) } else { 1 };
        self.vectores = Some(vectores);

        let pedida = carga::anotarse(&self.chip).and_then(|()| carga::pedir_carga(&mut self.chip));
        let alcance = match pedida {
            Ok(a) => a,
            Err(f) => {
                self.vectores = None;
                self.borrarse(false);
                return Err(f.en("al pedir la carga"));
            }
        };
        self.duena = alcance >= Alcance::Puerto;
        // El pulso sigue la cuenta que ya hubiera.
        self.pulso = self.chip.leer(self.chip.buzon() + h::drv_func_mb__drv_pulse_mb as u32) & r::DRV_PULSE_SEQ_MASK;
        let preparada = self.preparar(alcance);
        // El turno se devuelve aunque haya fallado.
        let hecha = carga::cargado(&mut self.chip);
        if let Err(f) = preparada.and(hecha).and_then(|()| self.abrir()) {
            self.deshacer();
            return Err(f);
        }
        self.marcha = Marcha::Arriba;
        self.sucia = false;
        self.vaciar_notas();
        Ok(())
    }

    /// Los bloques del chip, la memoria del microcódigo y los avisos.
    fn preparar(&mut self, alcance: Alcance) -> Result<(), Fallo> {
        self.paginas.limpiar();
        let c = &mut self.chip;
        let inicio = Inicio {
            mc: &self.mc,
            paginas: &self.paginas,
            bloques: &self.bloques,
            etiqueta_exterior: self.etiqueta_exterior,
            mtu: usize::from(self.mtu),
            msix: self.via == Via::Varios,
            ventilador: self.enlace.requiere_ventilador(),
        };
        if alcance >= Alcance::Comun {
            inicio.comun(c).map_err(|f| f.en("al preparar lo común del chip"))?;
            if c.e1x() || alcance == Alcance::Chip {
                iniciar_phy_comunes(c)?;
            }
            if let Some(en) = c.compartida2(h::shmem2_region__netproc_fw_ver) {
                c.escribir(en, inicio::version_cargada(c));
            }
        }
        if alcance >= Alcance::Puerto {
            inicio.puerto(c).map_err(|f| f.en("al preparar el puerto"))?;
        }
        inicio.funcion(c).map_err(|f| f.en("al preparar la función"))?;

        self.enlace.avisar_modulo(c)?;
        for q in self.colas.iter_mut().take(self.activas) {
            q.preparar(c, &self.mc, &self.bloques);
        }
        self.lenta.preparar(c, &self.mc, &self.bloques);
        self.atenciones.preparar(c);
        if alcance >= Alcance::Comun {
            let agrupadas = self.mc.iro(213);
            estado::llenar(c, r::BAR_USTRORM_INTMEM + agrupadas.base, agrupadas.largo);
            if !c.e1x() {
                c.escribir8(r::BAR_CSTRORM_INTMEM + self.mc.iro(161).base, r::HC_IGU_NBC_MODE as u8);
            }
        }
        self.lenta.anunciar(c, &self.mc)?;
        if self.duena {
            // Sin reparto del envío entre funciones.
            let en = r::BAR_XSTRORM_INTMEM + self.mc.iro(43).en(c.puerto());
            estado::llenar(c, en, h::MEDIDA_cmng_struct_per_port as u32);
        }
        self.cuentas.preparar(c, &self.lenta, self.colas.get(..self.activas).unwrap_or(&[]));
        estado::habilitar(c, self.via);
        if atenciones::sin_ventilador(c) {
            let mut vistas = atenciones::Vistas::default();
            atenciones::parar_por_ventilador(c, &mut self.enlace, &mut vistas);
            return Err(Fallo::protocolo(vistas.notas.join("; ")));
        }
        ordenes!(self).empezar().map_err(|f| f.en("al empezar la función en el microcódigo"))
    }

    /// Las colas, los filtros y el enlace.
    fn abrir(&mut self) -> Result<(), Fallo> {
        let como = Apertura { mtu: self.mtu, quitar_vlan: self.vlan.is_some(), primero: self.cliente() };
        for q in self.colas.iter_mut().take(self.activas) {
            q.abrir(&self.chip, &self.mc, &self.bloques, &mut self.lenta, &self.paginas, &como)
                .map_err(|f| f.en("al abrir una cola"))?;
        }
        let cliente = self.cliente();
        filtros::repartir(&mut ordenes!(self), cliente, self.activas as u32, &self.clave)
            .map_err(|f| f.en("al repartir la recepción"))?;
        self.filtros.olvidar();
        self.enlace.mac = self.mac;
        // Los primeros no aguantan pedir pausa con tramas grandes.
        self.enlace.anuncio_flujo = if self.chip.e1x() && self.mtu > 5000 { flujo::ENVIO } else { flujo::AMBOS };
        if self.duena {
            con_mdio(&mut self.chip, |c| self.enlace.iniciar(c)).map_err(|f| f.en("al preparar el enlace"))?;
        } else {
            self.enlace.releer(&self.chip);
        }
        self.aplicar_filtro()?;
        carga::anunciar_rasgos(&self.chip, Some(self.mtu));
        Ok(())
    }

    fn cliente(&self) -> u32 {
        self.colas.first().map_or(0, |q| q.cliente)
    }

    /// Recoge una carga que quedó a medias.
    fn deshacer(&mut self) {
        estado::callar(&self.chip);
        self.vectores = None;
        let mut notas = Vec::new();
        if self.duena && self.enlace.iniciado {
            ver(&mut notas, "apagar el enlace", con_mdio(&mut self.chip, |c| self.enlace.apagar(c)));
        }
        if !self.chip.e1x() {
            inicio::apagar_funcion(&self.chip);
        }
        self.chip.dmae_lista = false;
        ver(&mut notas, "cerrar la carga", carga::descargado(&mut self.chip, false));
        for q in &mut self.colas {
            q.abierta = false;
        }
        self.duena = false;
        self.sucia = true;
        self.marcha = Marcha::Abajo;
        self.borrarse(false);
        self.avisar_todo(notas);
        self.vaciar_notas();
    }

    // ---- Descarga ----

    /// La suelta en orden. `dormir`: el equipo se va a dormir y puede tener que
    /// despertarlo.
    fn bajar(&mut self, dormir: bool) {
        if self.marcha != Marcha::Arriba {
            return;
        }
        if self.no_esta() {
            return self.irse();
        }
        self.marcha = Marcha::Abajo;
        self.espera = 0;
        let mut notas = Vec::new();
        self.despedirse();
        espera::hasta(1_000_000, || {
            self.colas.iter_mut().take(self.activas).fold(true, |vacias, q| {
                q.liberar();
                vacias && q.en_uso() == 0
            })
        });
        espera::pausa_ms(1);
        let cliente = self.cliente();
        let p = self.chip.puerto();
        ver(&mut notas, "quitar las direcciones", self.filtros.poner_direcciones(&mut ordenes!(self), cliente, &[]));
        if !self.chip.e1() {
            self.chip.escribir(r::NIG_REG_LLH0_FUNC_EN + p * 8, 0);
        }
        ver(&mut notas, "dejar de recibir", filtros::poner_modo(&mut ordenes!(self), cliente, Modo::Nada));
        ver(&mut notas, "quitar los grupos", self.filtros.poner_grupos(&mut ordenes!(self), &[]));

        let mensaje = if !dormir {
            r::DRV_MSG_CODE_UNLOAD_REQ_WOL_DIS
        } else if !self.despierta {
            r::DRV_MSG_CODE_UNLOAD_REQ_WOL_MCP
        } else if self.despertar.magico {
            ver(&mut notas, "preparar el despertar", self.preparar_despertar());
            r::DRV_MSG_CODE_UNLOAD_REQ_WOL_EN
        } else {
            r::DRV_MSG_CODE_UNLOAD_REQ_WOL_DIS
        };
        let alcance = match carga::pedir_descarga(&mut self.chip, mensaje) {
            Ok(a) => a,
            Err(f) => {
                notas.push(format!("al pedir la descarga: {}", f));
                Alcance::Funcion
            }
        };
        let paradas = notas.len();
        for q in self.colas.iter_mut().take(self.activas) {
            ver(&mut notas, "cerrar una cola", q.cerrar(&self.chip, &self.mc, &self.bloques, &mut self.lenta));
        }
        ver(&mut notas, "terminar la función", ordenes!(self).terminar());
        self.sucia = notas.len() != paradas;
        estado::callar(&self.chip);
        self.vectores = None;
        self.recoger_chip(alcance, &mut notas);
        ver(&mut notas, "cerrar la descarga", carga::descarga_hecha(&mut self.chip, false));
        self.duena = false;
        self.borrarse(true);
        self.avisar_todo(notas);
        self.vaciar_notas();
    }

    /// Lo primero de toda descarga: decirlo, y guardar lo contado.
    fn despedirse(&mut self) {
        carga::anunciar_rasgos(&self.chip, None);
        self.latir(r::DRV_PULSE_ALWAYS_ALIVE);
        self.cuentas.recoger(&self.lenta, self.duena);
        self.cuentas.guardar(&mut self.colas);
    }

    /// Deja quieto lo que ya no usa nadie, de lo del puerto a lo común.
    fn recoger_chip(&mut self, alcance: Alcance, notas: &mut Vec<String>) {
        let p = self.chip.puerto();
        if alcance >= Alcance::Puerto {
            ver(notas, "apagar el enlace", con_mdio(&mut self.chip, |c| self.enlace.apagar(c)));
            let c = &self.chip;
            c.escribir(r::NIG_REG_MASK_INTERRUPT_PORT0 + p * 4, 0);
            carga::abrir_recepcion(c, p, false);
            c.escribir(r::MISC_REG_AEU_MASK_ATTN_FUNC_0 + p * 4, 0);
            espera::pausa_ms(100);
            let quedan = c.leer(r::BRB1_REG_PORT_NUM_OCC_BLOCKS_0 + p * 4);
            if quedan != 0 {
                notas.push(format!("la memoria de paso del puerto no se vació: quedan {} bloques", quedan));
            }
        }
        let c = &mut self.chip;
        self.lenta.olvidar(c, &self.mc);
        for n in 0..self.activas as u32 {
            self.bloques.apagar(c, &self.mc, n);
        }
        self.bloques.apagar_defecto(c, &self.mc);
        if c.e1x() {
            c.escribir(r::HC_REG_LEADING_EDGE_0 + p * 8, 0);
            c.escribir(r::HC_REG_TRAILING_EDGE_0 + p * 8, 0);
        } else {
            c.escribir(r::IGU_REG_LEADING_EDGE_LATCH, 0);
            c.escribir(r::IGU_REG_TRAILING_EDGE_LATCH, 0);
        }
        ver(notas, "vaciar la tabla de páginas", inicio::limpiar_ilt(c));
        if !c.e1x() {
            if c.vn() == 3 {
                inicio::limites_temporizador(c);
            }
            inicio::apagar_funcion(c);
        }
        c.dmae_lista = false;
        if alcance >= Alcance::Comun {
            let turno = c.tomar(r::HW_LOCK_RESOURCE_RESET);
            inicio::reponer_comun(c);
            if turno.is_ok() {
                c.soltar(r::HW_LOCK_RESOURCE_RESET);
            }
            ver(notas, "tomar el turno del reinicio", turno);
        }
    }

    /// Ya no la usa. Con `mirar`, una avería que quede obliga a la próxima carga
    /// a reiniciar el chip.
    fn borrarse(&mut self, mirar: bool) {
        let mut notas = Vec::new();
        if mirar && let Some(a) = atenciones::paridad(&self.chip, &mut notas) {
            ver(&mut notas, "anotar la avería", carga::marcar_reinicio(&self.chip, a.entera));
        }
        match carga::borrarse(&self.chip) {
            Ok(false) if !carga::reinicio_pendiente(&self.chip) => recuperar::no_cerrar(&self.chip),
            Ok(_) => {}
            Err(f) => notas.push(format!("al borrarse de los que usan el chip: {}", f)),
        }
        self.avisar_todo(notas);
    }

    /// La dirección que buscará el MAC en el paquete mágico y el permiso para
    /// despertar.
    fn preparar_despertar(&self) -> Result<(), Fallo> {
        let c = &self.chip;
        let m = &self.mac;
        let emac = if c.puerto() != 0 { r::GRCBASE_EMAC1 } else { r::GRCBASE_EMAC0 };
        let en = emac + r::EMAC_REG_EMAC_MAC_MATCH + (c.vn() + 1) * 8;
        c.escribir(en, u32::from(u16::from_be_bytes([m[0], m[1]])));
        c.escribir(en + 4, u32::from_be_bytes([m[2], m[3], m[4], m[5]]));
        let caps = Pci::de(&c.aparato);
        if let Some(en) = caps.buscar(id::ENERGIA)? {
            caps.escribir16(en + 4, caps.leer16(en + 4)? | PME_PERMITIDO | PME_AVISO)?;
        }
        Ok(())
    }

    // ---- Averías ----

    /// Suelta el chip sin pedirle nada más y espera a que se reinicie.
    fn averiar(&mut self, a: Averia) {
        if self.marcha != Marcha::Arriba {
            return;
        }
        if self.no_esta() {
            return self.irse();
        }
        self.reinicios = self.reinicios.wrapping_add(1);
        self.marcha = Marcha::Averiada;
        self.espera = 0;
        self.sucia = true;
        let mut notas = Vec::new();
        self.lider = self.chip.probar(recuperar::cerrojo(&self.chip));
        if self.lider {
            ver(&mut notas, "anotar la avería", carga::marcar_reinicio(&self.chip, a.entera));
        }
        self.despedirse();
        let pedida = carga::pedir_descarga(&mut self.chip, r::DRV_MSG_CODE_UNLOAD_REQ_WOL_DIS);
        ver(&mut notas, "pedir la descarga", pedida.map(drop));
        if !self.chip.e1x() {
            inicio::apagar_funcion(&self.chip);
        }
        estado::callar(&self.chip);
        self.vectores = None;
        self.chip.dmae_lista = false;
        ver(&mut notas, "cerrar la descarga", carga::descarga_hecha(&mut self.chip, false));
        for q in &mut self.colas {
            q.abierta = false;
        }
        self.duena = false;
        self.enlace.iniciado = false;
        if let Err(f) = carga::borrarse(&self.chip) {
            notas.push(format!("al borrarse de los que usan el chip: {}", f));
        }
        self.avisar_todo(notas);
        self.vaciar_notas();
    }

    /// Un paso hacia el reinicio pendiente. `true` si ya no hay ninguno.
    fn paso_reinicio(&mut self) -> Result<bool, Fallo> {
        if !self.lider {
            if !carga::reinicio_pendiente(&self.chip) {
                return Ok(true);
            }
            self.lider = self.chip.probar(recuperar::cerrojo(&self.chip));
            if !self.lider {
                return Ok(false);
            }
        }
        let entera = carga::reinicio_entero(&self.chip);
        if carga::hay_otras(&self.chip) || entera && carga::hay_en_el_otro(&self.chip) {
            return Ok(false);
        }
        let listo = recuperar::reiniciar_chip(&mut self.chip, entera);
        self.soltar_mando();
        listo.map(|()| true).map_err(|f| f.en("al reiniciar el chip tras una avería"))
    }

    fn soltar_mando(&mut self) {
        if core::mem::take(&mut self.lider) {
            self.chip.soltar(recuperar::cerrojo(&self.chip));
        }
    }

    fn perder(&mut self, por: String) {
        self.soltar_mando();
        self.marcha = Marcha::Perdida;
        self.diario.avisar(format!("{}; la tarjeta queda fuera hasta apagar el equipo", por));
    }

    /// Lo que toca cada segundo cuando no está en marcha.
    fn volver(&mut self) {
        self.espera = self.espera.saturating_add(1);
        match self.marcha {
            Marcha::Averiada => match self.paso_reinicio() {
                Ok(true) => {
                    if let Err(f) = self.cargar() {
                        self.fallo_al_volver(f);
                    }
                }
                Ok(false) if self.espera >= PACIENCIA => {
                    self.perder(String::from("otra función no suelta el chip averiado"));
                }
                Ok(false) => {}
                Err(f) => self.perder(format!("{}", f)),
            },
            Marcha::Abajo if self.espera.is_multiple_of(REINTENTO) => {
                if let Err(f) = self.levantar() {
                    self.fallo_al_volver(f);
                }
            }
            _ => {}
        }
    }

    fn fallo_al_volver(&mut self, f: Fallo) {
        self.soltar_mando();
        self.marcha = Marcha::Abajo;
        self.espera = 0;
        self.diario.avisar(format!("no se pudo volver a levantar la tarjeta: {}", f));
    }

    fn reiniciar(&mut self) {
        self.reinicios = self.reinicios.wrapping_add(1);
        self.bajar(false);
        if let Err(f) = self.levantar() {
            self.fallo_al_volver(f);
        }
    }

    // ---- Avisos ----

    pub fn atender(&mut self, numero: u32) -> Novedades {
        let mut novedades = Novedades::default();
        if self.ausente || self.suspendida || self.marcha != Marcha::Arriba {
            return novedades;
        }
        self.interrupciones = self.interrupciones.wrapping_add(1);
        let juntos = self.via != Via::Varios;
        if juntos {
            estado::acusar_todo(&self.chip);
        }
        if juntos || numero == 0 {
            self.atender_lenta();
            novedades.enlace = self.cambio_de_enlace();
        }
        if self.marcha == Marcha::Arriba {
            let cuales = if juntos {
                0..self.activas
            } else {
                match numero.checked_sub(1) {
                    Some(n) if (n as usize) < self.activas => n as usize..n as usize + 1,
                    _ => 0..0,
                }
            };
            let mut queda = false;
            for q in self.colas.iter_mut().take(cuales.end).skip(cuales.start) {
                let indice = q.callar(&self.chip, &self.bloques);
                q.liberar();
                queda |= q.recoger(&self.chip, TANDA, false);
                q.rearmar(&self.chip, &self.bloques, indice);
                novedades.tramas.append(&mut q.tomar_tramas());
            }
            if let Some(lista) = &self.vlan {
                // La 0 solo lleva prioridad.
                novedades.tramas.retain(|t| t.vlan.is_none_or(|v| v & 0xfff == 0 || lista.contains(&(v & 0xfff))));
            }
            if queda && let Err(f) = self.avisos.avisar(numero, [0; 4]) {
                self.diario.avisar(format!("al pedirse seguir recibiendo: {}", f));
            }
        }
        let vector = if juntos { 0 } else { numero };
        if let Some(v) = &self.vectores
            && vector < v.cantidad()
            && let Err(f) = v.confirmar(vector)
        {
            self.diario.avisar(format!("al rearmar la interrupción: {}", f));
        }
        novedades
    }

    /// Los sucesos del microcódigo y las atenciones.
    fn atender_lenta(&mut self) {
        self.bloques.acusar(&self.chip, self.bloques.defecto, r::USTORM_ID, 0, Permiso::Callar, false);
        let traido = self.lenta.recoger(&self.chip, &self.mc, &self.bloques);
        let mut vistas = atenciones::Vistas::default();
        if traido.atenciones {
            self.lenta.anotar_atencion();
            let (bits, acusadas) = self.lenta.atenciones();
            let antes = self.duena;
            vistas = self.atenciones.atender(
                &mut self.chip,
                &self.mc,
                &mut self.enlace,
                &mut self.duena,
                bits,
                acusadas,
            );
            if self.duena && !antes {
                // El enlace lo dejó andando quien llevaba el puerto.
                self.enlace.iniciado = true;
            }
        }
        self.lenta.cerrar(&self.chip, &self.bloques);
        self.avisar_todo(vistas.notas);
        self.vaciar_notas();
        if vistas.ventilador {
            self.bajar(false);
            if !self.ausente {
                self.perder(String::from("sin ventilador"));
            }
        } else if let Some(a) = vistas.averia {
            self.averiar(a);
        }
    }

    fn ahora(&self) -> EstadoEnlace {
        let v = &self.enlace.v;
        if self.marcha != Marcha::Arriba || !v.arriba {
            return EstadoEnlace::default();
        }
        EstadoEnlace { arriba: true, velocidad: v.velocidad, duplex: if v.completo { 2 } else { 1 } }
    }

    fn cambio_de_enlace(&mut self) -> Option<EstadoEnlace> {
        self.enlace.cambio = false;
        let ahora = self.ahora();
        (core::mem::replace(&mut self.ultimo, ahora) != ahora).then_some(ahora)
    }

    fn avisar_todo(&mut self, notas: Vec<String>) {
        for nota in notas {
            self.diario.avisar(nota);
        }
    }

    fn vaciar_notas(&mut self) {
        for nota in core::mem::take(&mut self.enlace.notas) {
            self.diario.anotar(nota);
        }
    }

    // ---- Cada segundo ----

    pub fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.ausente || self.suspendida {
            return None;
        }
        if self.no_esta() {
            self.irse();
            return self.cambio_de_enlace();
        }
        if self.marcha == Marcha::Arriba {
            self.repasar();
        } else {
            self.volver();
        }
        self.cambio_de_enlace()
    }

    /// La quitaron: no hay a quién pedirle nada.
    fn irse(&mut self) {
        self.ausente = true;
        self.marcha = Marcha::Abajo;
        self.vectores = None;
        self.lider = false;
        self.diario.avisar("la tarjeta ya no está");
    }

    fn no_esta(&self) -> bool {
        matches!(self.chip.aparato.config_leer(0, 2), Ok(0xffff) | Err(_))
    }

    fn repasar(&mut self) {
        self.latir(0);
        // Por si se perdió un aviso.
        self.atender_lenta();
        if self.marcha != Marcha::Arriba {
            return;
        }
        let en_marcha = self.duena.then_some(self.enlace.v.mac);
        if let Err(f) = self.cuentas.repasar(&mut self.chip, &self.mc, &mut self.lenta, en_marcha) {
            self.diario.avisar(format!("al leer los contadores: {}", f));
        }
        if self.duena {
            if let Err(f) = con_mdio(&mut self.chip, |c| self.enlace.repasar(c)) {
                self.diario.avisar(format!("al repasar el enlace: {}", f));
            }
        } else {
            self.enlace.releer(&self.chip);
        }
        self.vaciar_notas();
        if carga::reinicio_pendiente(&self.chip) {
            self.diario.avisar("otra función pidió reiniciar el chip");
            self.averiar(Averia { entera: false });
            return;
        }
        if self.lenta.trabada {
            self.diario.avisar("el microcódigo dejó de contestar: se reinicia el chip");
            self.averiar(Averia { entera: false });
            return;
        }
        let mut trabada = false;
        for q in self.colas.iter_mut().take(self.activas) {
            q.liberar();
            q.quieta = if q.en_uso() != 0 && q.enviados == q.visto { q.quieta + 1 } else { 0 };
            q.visto = q.enviados;
            trabada |= q.quieta >= TRABADA;
        }
        if trabada {
            self.diario.avisar(format!("un envío lleva {} s sin avanzar: se vuelve a cargar la función", TRABADA));
            self.reiniciar();
        }
    }

    /// El pulso con que el firmware de gestión sabe que el controlador vive.
    fn latir(&mut self, ademas: u32) {
        self.pulso = self.pulso.wrapping_add(1) & r::DRV_PULSE_SEQ_MASK;
        let c = &self.chip;
        c.escribir(c.buzon() + h::drv_func_mb__drv_pulse_mb as u32, self.pulso | ademas);
        let suyo = c.leer(c.buzon() + h::drv_func_mb__mcp_pulse_mb as u32) & r::MCP_PULSE_SEQ_MASK;
        let muda = ademas == 0 && self.pulso.wrapping_sub(suyo) & r::MCP_PULSE_SEQ_MASK > ATRASO;
        if muda && !self.gestion_muda {
            self.diario.avisar(format!(
                "el firmware de gestión no sigue el pulso del controlador ({:#x} y va por {:#x})",
                suyo, self.pulso
            ));
        }
        self.gestion_muda = muda;
    }

    // ---- Envío y ajustes ----

    pub fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendida {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente || self.marcha != Marcha::Arriba {
            return Err(ErrorTx::Ausente);
        }
        // Cabecera y una etiqueta puesta en los datos.
        let tope = if envio.segmentar.is_some() { MAX_SEGMENTAR } else { usize::from(self.mtu) + 18 };
        if !(14..=tope).contains(&envio.datos.len()) {
            return Err(ErrorTx::Medida);
        }
        match self.colas.get_mut(usize::from(envio.cola)) {
            Some(q) if q.abierta => q.enviar(&self.chip, &self.timbres, envio),
            _ => Err(ErrorTx::NoSoportado),
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        let colas = self.activas as u16;
        Capacidades {
            mtu_maximo: MTU_GRANDE,
            colas_envio: colas,
            colas_recepcion: colas,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: MAX_SEGMENTAR as u32,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.enlace.velocidades().into_iter().fold(0, |b, v| b | bit_de(v)),
            despierta_magico: self.despierta,
            despierta_enlace: false,
        }
    }

    pub fn contadores(&self) -> Contadores {
        self.cuentas.leer(&self.colas, self.interrupciones, self.reinicios)
    }

    pub fn describir(&self) -> String {
        let avisos = self.vectores.as_ref().map_or(String::from("sin interrupciones"), |v| {
            format!("{} con {} vectores", v.nombre(), v.cantidad())
        });
        let gestion = self.chip.leer_puerto().version_arranque;
        format!(
            "{}, firmware de gestión {}.{}.{}; {}; MAC {}, MTU {}, {} colas, {}, {}; {}",
            self.chip.descripcion(),
            gestion >> 16,
            (gestion >> 8) & 0xff,
            gestion & 0xff,
            self.enlace.describir(&self.chip),
            comun::texto_mac(&self.mac),
            self.mtu,
            self.activas,
            avisos,
            match self.marcha {
                Marcha::Arriba if self.duena => "en marcha y llevando el puerto",
                Marcha::Arriba => "en marcha",
                Marcha::Abajo => "suelta",
                Marcha::Averiada => "esperando el reinicio del chip",
                Marcha::Perdida => "fuera de servicio",
            },
            self.ultimo.texto()
        )
    }

    /// Pone las direcciones, los grupos y el modo pedidos.
    fn aplicar_filtro(&mut self) -> Result<(), Fallo> {
        let cliente = self.cliente();
        let mut propias = alloc::vec![self.mac];
        for m in &self.filtro.direcciones {
            if comun::mac_valida(m) && !propias.contains(m) {
                propias.push(*m);
            }
        }
        // Con más de las que caben solo queda aceptar todo.
        let sobran = propias.len() > DIRECCIONES;
        propias.truncate(DIRECCIONES);
        let grupos = &self.filtro.grupos;
        let modo = if self.filtro.promiscuo || sobran {
            Modo::Promiscuo
        } else if self.filtro.todos_los_grupos || !Filtros::caben(&self.chip, grupos.len()) {
            Modo::TodosLosGrupos
        } else {
            Modo::Normal
        };
        let grupos: &[[u8; 6]] = if modo == Modo::Normal { grupos } else { &[] };
        let mut o = ordenes!(self);
        self.filtros.poner_direcciones(&mut o, cliente, &propias).map_err(|f| f.en("al poner las direcciones"))?;
        if modo != Modo::Normal {
            // Se abre antes de quitar los grupos, para no perder ninguno.
            filtros::poner_modo(&mut o, cliente, modo)?;
        }
        self.filtros.poner_grupos(&mut o, grupos).map_err(|f| f.en("al poner los grupos"))?;
        if modo == Modo::Normal {
            filtros::poner_modo(&mut o, cliente, modo)?;
        }
        Ok(())
    }

    /// Los ajustes guardados se ponen solos en la próxima carga.
    fn en_marcha(&self) -> bool {
        self.marcha == Marcha::Arriba && !self.ausente && !self.suspendida
    }

    pub fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        if !comun::mac_valida(&mac) {
            return Err(Fallo::no_soportado("una dirección de grupo o nula"));
        }
        let anterior = core::mem::replace(&mut self.mac, mac);
        if self.en_marcha()
            && let Err(f) = self.aplicar_filtro()
        {
            self.mac = anterior;
            let _ = self.aplicar_filtro();
            return Err(f);
        }
        self.enlace.mac = mac;
        Ok(())
    }

    pub fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        if self.en_marcha() { self.aplicar_filtro() } else { Ok(()) }
    }

    pub fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        let quitar = vlan.is_some();
        self.vlan = vlan.map(Vec::from);
        if !self.en_marcha() {
            return Ok(());
        }
        for q in self.colas.iter_mut().take(self.activas) {
            if q.quitar_vlan != quitar {
                q.cambiar_vlan(&self.chip, &self.mc, &self.bloques, &mut self.lenta, quitar)?;
            }
        }
        Ok(())
    }

    pub fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(68..=MTU_GRANDE).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        if mtu == self.mtu {
            return Ok(());
        }
        // La memoria nueva se consigue antes de deshacer lo que anda.
        let mut nuevas = Vec::new();
        for n in 0..self.colas.len() as u32 {
            nuevas.push(Cola::nueva(&self.chip, &self.bloques, &self.dma, n, mtu)?);
        }
        let andaba = self.en_marcha();
        self.bajar(false);
        self.cuentas.guardar(&mut self.colas);
        let viejas = core::mem::replace(&mut self.colas, nuevas);
        let anterior = core::mem::replace(&mut self.mtu, mtu);
        let paro_mal = self.sucia;
        if andaba && let Err(f) = self.levantar() {
            self.diario.avisar(format!("con el MTU {}: {}", mtu, f));
            self.mtu = anterior;
            // Las dos memorias las pudo haber visto el chip.
            core::mem::forget(core::mem::replace(&mut self.colas, viejas));
            if let Err(otro) = self.levantar() {
                self.fallo_al_volver(otro);
            }
            return Err(f);
        }
        if paro_mal {
            // El chip pudo quedarse escribiendo en ella.
            core::mem::forget(viejas);
        }
        Ok(())
    }

    pub fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if self.en_marcha() && !self.duena {
            return Err(Fallo::no_soportado("elegir la velocidad: otra función lleva el puerto"));
        }
        let antes = self.enlace.pedidos;
        let hay = self.enlace.velocidades();
        match como {
            Negociar::Todo => self.enlace.pedir_todo(),
            Negociar::Solo(bits) => {
                let todas = hay.iter().fold(0, |b, v| b | bit_de(*v));
                if bits == 0 || bits & !todas != 0 {
                    return Err(Fallo::no_soportado("alguna de esas velocidades en este puerto"));
                }
                if bits == todas {
                    self.enlace.pedir_todo();
                } else {
                    let pedidas: Vec<u32> = hay.into_iter().filter(|v| bit_de(*v) & bits != 0).collect();
                    self.enlace.pedir(&pedidas, None)?;
                }
            }
            Negociar::Fijo(velocidad, completo) => self.enlace.pedir(&[velocidad], Some(completo))?,
        }
        if !self.en_marcha() {
            return Ok(());
        }
        if let Err(f) = self.rehacer_enlace() {
            self.enlace.pedidos = antes;
            if let Err(otro) = self.rehacer_enlace() {
                self.diario.avisar(format!("al volver a la velocidad de antes: {}", otro));
            }
            return Err(f);
        }
        self.vaciar_notas();
        Ok(())
    }

    fn rehacer_enlace(&mut self) -> Result<(), Fallo> {
        con_mdio(&mut self.chip, |c| {
            let apagado = self.enlace.apagar(c);
            self.enlace.anotar_si_falla(apagado);
            self.enlace.iniciar(c)
        })
    }

    pub fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if que.enlace || que.magico && !self.despierta {
            return Err(Fallo::no_soportado("ese modo de despertar con esta tarjeta"));
        }
        self.despertar = que;
        Ok(())
    }

    // ---- Dormir y soltar ----

    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.ausente || self.suspendida {
            return notas;
        }
        self.bajar(true);
        self.soltar_mando();
        if self.marcha == Marcha::Averiada {
            self.marcha = Marcha::Abajo;
        }
        self.suspendida = true;
        self.ultimo = EstadoEnlace::default();
        if self.despertar.magico && self.despierta {
            notas.push(String::from("preparada para despertar con el paquete mágico"));
        }
        if self.sucia {
            notas.push(String::from("el microcódigo no confirmó la parada: se corta el acceso a la memoria"));
        }
        if let Err(e) = self.chip.aparato.bus_maestro(false) {
            notas.push(format!("al quitar el bus maestro: {}", e.nombre()));
        }
        notas
    }

    /// Las tramas que esperaban salir se pierden: devuelve cuántas eran.
    pub fn reanudar(&mut self) -> Result<usize, Fallo> {
        if self.no_esta() {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        let perdidas = self.colas.iter().map(Cola::en_uso).sum();
        {
            let caps = Pci::de(&self.chip.aparato);
            caps.despertar()?;
            let orden = caps.leer16(0x04)?;
            caps.escribir16(0x04, orden | 2)?;
            if let Some(en) = caps.buscar(id::ENERGIA)? {
                // El aviso se borra escribiéndolo.
                caps.escribir16(en + 4, caps.leer16(en + 4)? & !PME_PERMITIDO | PME_AVISO)?;
            }
        }
        self.chip.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        self.chip.abrir_lecturas();
        self.chip.iniciar_memoria_compartida()?;
        self.suspendida = false;
        if self.marcha == Marcha::Perdida {
            return Err(Fallo::protocolo("la tarjeta estaba fuera de servicio antes de dormir"));
        }
        self.levantar()?;
        Ok(perdidas)
    }

    pub fn apagar(&mut self) {
        if !self.ausente && !self.suspendida {
            self.bajar(false);
            self.soltar_mando();
        }
        self.vectores = None;
        // Con esto el chip ya no llega a la memoria que se devuelve.
        let _ = self.chip.aparato.bus_maestro(false);
    }
}

/// En el control de energía de PCI.
const PME_PERMITIDO: u16 = 1 << 8;
const PME_AVISO: u16 = 1 << 15;

fn ver(notas: &mut Vec<String>, que: &str, listo: Result<(), Fallo>) {
    if let Err(f) = listo {
        notas.push(format!("al {}: {}", que, f));
    }
}

fn bit_de(velocidad: u32) -> u32 {
    match velocidad {
        10 => velocidades::M10,
        100 => velocidades::M100,
        1000 => velocidades::G1,
        2500 => velocidades::G2_5,
        10_000 => velocidades::G10,
        20_000 => velocidades::G20,
        _ => 0,
    }
}

/// Arranca los PHY externos que comparten los puertos, si no lo hace ya el
/// firmware de gestión.
fn iniciar_phy_comunes(c: &mut Chip) -> Result<(), Fallo> {
    if c.compartida2(h::shmem2_region__lfa_host_addr + 4 * c.puerto() as usize).is_some() {
        return Ok(());
    }
    let mio = (c.shmem, c.shmem2);
    let leer = |campo: usize| c.compartida2(campo).map_or(0, |en| c.leer(en));
    let caminos = if c.e1x() {
        [mio, mio]
    } else {
        let otro = (leer(h::shmem2_region__other_shmem_base_addr), leer(h::shmem2_region__other_shmem2_base_addr));
        // Si el firmware de gestión no dice dónde está la otra, solo hay esta.
        [mio, if otro.0 == 0 { mio } else { otro }]
    };
    con_mdio(c, |c| opticos::iniciar_comunes(c, &caminos)).map_err(|f| f.en("al arrancar los PHY externos"))
}
