---
id: ctl-usb-ehci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/usb/ehci
depende_de: [controlador, usb-anfitrion]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-usb-ehci

## Qué hace y qué promete
Anfitriones EHCI 1.0 (PCI 0C0320). Fuentes en I-069.

- Toma el controlador del firmware (USBLEGSUP) al arrancar y al reanudar.
- Los aparatos de baja y plena velocidad en un puerto raíz pasan al compañero (`Conexion::Cedida`);
  sin compañeros falla con `NoSoportado`, salvo los de traductor propio (TDI, Intel CE4100).
- Control, bulk e interrupción por QH y qTD; isócronas por iTD y, tras un traductor, siTD.
- Reparte el 80 % de cada microtrama y el 90 % de cada trama de traductor; sin sitio, `Lleno`.
- Quitar un QH asíncrono usa dos veces el timbre IAA.
- Admite `Datos::Fijados`. Pruebas de puerto de USB 2.0.
- Rarezas: AMD-8111 (se rechaza), NVIDIA MCP04/CK804/CK8 (memoria bajo 2 GiB), NForce2 (sin
  suspensión de puerto), VIA VT6212 y sobrecorriente falsa de VIA, ATI SB600, AMD/ATI (QH activos tras
  IAA), AMD SB700/SB800/Hudson (la lista de tramas nunca tiene entradas vacías; se aplica a todos),
  MosChip (FRINDEX), Genesys GL880S (puertos de más).

## Se toca libremente
Mensajes, tamaños máximos de los pozos, plazos de espera.

## No tocar sin revisar
Orden de escritura en `colas.rs` (el token del primer qTD va al final) y en `agenda.rs` (las listas
se escriben de atrás hacia adelante).

## Dónde tener más cuidado
Las máscaras de las transacciones partidas (`reservar_partido`) y el qTD ficticio, que es el
alternativo de la transferencia anterior.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- Isócrona de entrada de plena velocidad tras un traductor de más de unos 940 bytes (pide el puntero
  hacia atrás del siTD): `abrir` contesta `Lleno`. Sin FSTN.
- Arreglo del PLL de los AMD (escribe en el puente sur): lo isócrono puede entrecortarse en esos.
- AMD SB700 revisiones 3A/3B: el arreglo de SB600 no se aplica (la revisión es la del SMBus).
- No se rebalancea el horario periódico; sin indicadores de puerto ni puerto de depuración.
- L1 (LPM): `NoSoportado`.
- El controlador no se suspende solo cuando está ocioso.
