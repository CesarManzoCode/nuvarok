---
id: ctl-periferico-fido
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/fido
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314, E-393]
zonas_protegidas: []
---

# ctl-periferico-fido

## Qué hace y qué promete

Llaves FIDO: CTAPHID sobre los reportes HID (canal, mensajes repartidos, KEEPALIVE, CANCEL,
errores). Lo que va dentro lo arma [fido2](fido2.md) en el programa.
- Una regla por llave conocida (fabricante y producto) sobre su interfaz 3/0/0, y al arrancar
  se exige el uso HID `F1D0:0001` en el descriptor de reporte.
- Cada KEEPALIVE se avisa a quien lo pida; una transacción a la vez; `cancelar` desde
  cualquier hilo.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
La lista de llaves (`llaves.rs`).

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Lo que se copia de un cerrojo para pasarlo a quien lo vuelve a tomar va en su propio `let` (E-393).
- La publicación USB no dice el uso HID: no hay regla para «cualquier llave FIDO» sin
  quitarle las demás HID a `hid-usb`. La solución general es que `usb` publique el uso.
- Necesita que `usb` deje libres las HID que no son teclado ni ratón de arranque.

### Lo que falta
- Nada se compiló ni se probó.
- Las llaves que no estén en la lista.
- CTAPHID por NFC o Bluetooth.

## Pruebas
Ninguna propia.
