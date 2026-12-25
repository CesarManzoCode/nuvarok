//! Plazos y cuentas de la especificación de USB PD, en milisegundos. Donde la
//! especificación da un intervalo se toma un valor dentro de él; los de espera
//! de una respuesta, cerca del máximo, porque el puerto se lee por un bus lento.

/// tTypeCSinkWaitCap (310–620).
pub const ESPERA_CAPACIDADES: u64 = 465;
/// tTypeCSendSourceCap (100–200).
pub const REPETIR_CAPACIDADES: u64 = 150;
/// nCapsCount.
pub const CUENTA_CAPACIDADES: u32 = 50;
/// tSenderResponse.
pub const RESPUESTA: u64 = 33;
/// tPSTransition (450–550) y su versión EPR (830–1020).
pub const TRANSICION: u64 = 500;
pub const TRANSICION_EPR: u64 = 925;
/// tSrcTransition (25–35).
pub const FUENTE_TRANSICION: u64 = 30;
/// Lo que se le da a la fuente propia para llegar a la tensión (tSrcReady, 285 máximo).
pub const FUENTE_LISTA: u64 = 100;
/// tPSSourceOff (750–920).
pub const APAGADO_DE_LA_FUENTE: u64 = 835;
/// tPSSourceOn (390–480).
pub const ENCENDIDO_DE_LA_FUENTE: u64 = 435;
/// tSwapSourceStart (mínimo 20).
pub const ARRANQUE_TRAS_CANJE: u64 = 30;
/// tPSHardReset (25–35).
pub const ANTES_DE_QUITAR_VBUS: u64 = 30;
/// tSrcRecover (660–1000).
pub const RECUPERAR_FUENTE: u64 = 830;
/// Lo que se espera como sumidero a que VBUS se vaya y vuelva tras un reinicio duro.
pub const REGRESO_DE_VBUS: u64 = 2000;
/// nHardResetCount.
pub const CUENTA_REINICIOS_DUROS: u32 = 2;
/// tVCONNSourceOn (máximo 100).
pub const ENCENDIDO_DE_VCONN: u64 = 100;
/// tVDMSenderResponse (24–30).
pub const RESPUESTA_VDM: u64 = 33;
/// tVDMWaitModeEntry y tVDMWaitModeExit (40–50).
pub const ENTRADA_A_MODO: u64 = 48;
/// tVDMBusy (mínimo 50).
pub const OCUPADO_VDM: u64 = 60;
/// Veces que se repite un VDM contestado con ocupado o sin contestar.
pub const CUENTA_VDM: u32 = 3;
/// tSinkRequest (mínimo 100): tras un `Wait`.
pub const REPETIR_PETICION: u64 = 100;
/// tPPSRequest (máximo 10 000).
pub const RENOVAR_PPS: u64 = 8000;
/// tSinkEPRKeepAlive (250–500).
pub const MANTENER_EPR: u64 = 375;
/// tEnterEPR (450–550).
pub const ENTRADA_A_EPR: u64 = 500;
/// tSinkTx (16–20): la fuente baja Rp y espera antes de empezar una secuencia.
pub const ANTES_DE_EMPEZAR: u64 = 18;
/// tEnterUSB.
pub const ENTRADA_A_USB4: u64 = 550;
/// Si el controlador no avisa que un envío terminó.
pub const ENVIO_PERDIDO: u64 = 200;
