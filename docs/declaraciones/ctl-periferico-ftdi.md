---
id: ctl-periferico-ftdi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/ftdi
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/periferico/ftdi/src/main.rs#eeprom_escribir
    huella: ""
    motivo: "Graba la memoria de configuración del adaptador: una imagen o una suma mal calculada puede dejarlo sin identificadores."
---

# ctl-periferico-ftdi

## Qué hace y qué promete

Adaptadores FTDI: SIO, FT232A/B/R, FT2232C/D/H, FT4232H, FT232H, la serie HP con USB-PD y
FT-X. Un puerto por interfaz; la versión sale de `bcdDevice`.
- Modo serie completo con divisor fraccionario, control de flujo y temporizador de latencia.
- Modos de bits (bit-bang, MPSSE, CBUS, FIFO), lectura de pines y CBUS.
- EEPROM: leerla y grabarla; se escriben solo las palabras que cambian, con la suma
  recalculada, y se vuelve a leer para confirmar.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Reglas de identificadores y plazos.

## No tocar sin revisar
La zona protegida: grabar la EEPROM.

## Dónde tener más cuidado
- Un FT232R con la EEPROM mal grabada puede cambiar de identificadores y dejar de reconocerse.
- El SIO no tiene EEPROM; un `bcdDevice` desconocido da `NoSoportado`.

### Lo que falta
- Nada se compiló ni se probó.
- 5 o 6 bits de datos: `NoSoportado`.
- Los identificadores de terceros que montan chips FTDI con su propio fabricante no están
  en las reglas.

## Pruebas
Ninguna propia.
