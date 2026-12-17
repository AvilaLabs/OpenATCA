--  The edge of the thread: reading the input, writing the output and the two clocks. The body
--  is the only code outside SPARK; it is a thin binding to the operating system's read, write,
--  poll and clock calls and holds no logic of the thread.
--

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-024
package Dis_IO
  with SPARK_Mode,
       Initializes    => null,
       Abstract_State => (World with External => (Async_Readers, Async_Writers,
                                                  Effective_Reads, Effective_Writes))
is
   --  What the command line asked for.
   type Config is record
      Valid      : Boolean := False;      --  the command line was understood
      H_Given    : Boolean := False;      --  --min-h-m was given
      Min_H_M    : I64 := 0;
      V_Given    : Boolean := False;      --  --min-v-ft was given
      Min_V_Ft   : I64 := 0;
      Max_Cycles : I64 := 0;              --  0 for no limit
   end record;

   --  Reads the command line and opens the input (a file, or standard input) and the output (a
   --  file, or standard output). A fault is reported on standard error and leaves Valid False.
   procedure Setup (Cfg : out Config)
   with Global => (In_Out => World);

   --  A line on standard error.
   procedure Say_Error (Message : String)
   with Global => (In_Out => World);

   type Read_Status is (Got_Data, End_Of_Input, Read_Failed);

   --  Waits until the input can be read or Timeout_Ms has passed.
   procedure Wait_Input (Timeout_Ms : Natural; Ready : out Boolean)
   with Global => (In_Out => World);

   --  Reads at most Max bytes into Into (First ..).
   procedure Read_Some
     (Into   : in out Byte_Array;
      First  : Natural;
      Max    : Natural;
      Got    : out Natural;
      Status : out Read_Status)
   with Global => (In_Out => World),
        Pre    => Max >= 1 and then Into'Last < 2**30 and then First >= Into'First and then First <= Into'Last
                  and then Max <= Into'Last - First + 1,
        Post   => Got <= Max;

   --  Writes Data (0 .. Len - 1) to the output in one call (more if the system takes it in
   --  parts), and flushes.
   procedure Write_Out (Data : Byte_Array; Len : Natural; Ok : out Boolean)
   with Global => (In_Out => World),
        Pre    => Data'First = 0 and then Data'Last < 2**30 and then Len <= Data'Length;

   --  The wall clock in Unix milliseconds, and a monotonic clock in microseconds.
   procedure Wall_Ms (Ms : out I64)
   with Global => (In_Out => World), Post => Ms in 0 .. 2**50;
   procedure Mono_Us (Us : out I64)
   with Global => (In_Out => World), Post => Us in 0 .. 2**60;

end Dis_IO;
